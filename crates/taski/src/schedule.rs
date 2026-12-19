//! Schedule construction.
//!
//! A [`Schedule`] is a directed acyclic graph (DAG) of tasks.
//!
//! If you don't need per-node metadata, use `Schedule<'_, ()>` and add tasks via:
//! - [`Schedule::add_input`]
//! - [`Schedule::add_node`]
//! - [`Schedule::add_closure`]
//!
//! If you do need metadata for custom policies or teardown coordination, use `Schedule<'_, L>`
//! and add tasks via the corresponding `*_with_metadata` methods.
//!
//! Schedules are *branded* by a `generativity` guard (`'id`), which prevents mixing handles from
//! different schedules.

use petgraph as pg;

use crate::{
    dag::{self, DAG},
    dependency::Dependencies,
    execution::Execution,
    task, trace,
};

use futures::Future;
use generativity::Guard;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT_SCHEDULE_ID: AtomicU64 = AtomicU64::new(1);

/// A scheduling error.
///
/// This covers preconditions that cause tasks to fail during scheduling.
#[derive(thiserror::Error, Debug, Clone, PartialEq)]
pub enum Error {
    /// A dependency failed, so the task could not be run.
    #[error("task dependency failed")]
    FailedDependency,
}

/// A schedule construction error.
#[derive(thiserror::Error, Debug, Clone, PartialEq)]
pub enum BuildError {
    /// A dependency belongs to a different schedule.
    #[error("dependency belongs to a different schedule")]
    DifferentScheduleDependency,

    /// A dependency handle does not refer to a node contained in this schedule.
    #[error("dependency is not contained in the schedule")]
    MissingDependency,
}

pub(crate) type TaskOutput<'id> = (
    dag::TaskId<'id>,
    trace::Task,
    Result<Box<dyn std::any::Any + Send>, task::Error>,
);

pub(crate) type TaskOutputFut<'id> = Pin<Box<dyn Future<Output = TaskOutput<'id>> + 'id>>;

/// Trait representing a schedulable task node.
///
/// Task nodes implement this trait.
///
/// This is an internal abstraction used by the executor and policies. It exists because the
/// schedule must store heterogeneous tasks (different input/output types) in a single graph.
pub trait Schedulable<'id, L: 'id>: Send + Sync + 'id {
    /// Indicates if the schedulable task has succeeded.
    ///
    /// A task is succeeded if its output is available.
    fn succeeded(&self, execution: &Execution<'id>) -> bool;

    /// Fails the schedulable task.
    fn fail(&self, execution: &mut Execution<'id>, err: task::Error);

    /// The result state of the task after completion.
    fn state(&self, execution: &Execution<'id>) -> task::State;

    /// The current task formatted as an argument.
    ///
    /// If the task succeeded, this is equivalent to its output.
    fn as_argument(&self, execution: &Execution<'id>) -> String;

    /// Signature of the task with the arguments.
    fn signature(&self) -> String {
        let dependencies: Vec<_> = self
            .dependencies()
            .iter()
            .map(|task_id| task_id.idx().index())
            .collect();
        format!("{}({dependencies:?})", self.name())
    }

    /// The creation time of the task.
    fn created_at(&self) -> Instant;

    /// The starting time of the task.
    ///
    /// If the task is still pending, `None` is returned.
    fn started_at(&self, execution: &Execution<'id>) -> Option<Instant>;

    /// The completion time of the task.
    ///
    /// If the task is still pending or running,
    /// `None` is returned.
    fn completed_at(&self, execution: &Execution<'id>) -> Option<Instant>;

    /// Unique index of the task node in the DAG graph
    fn index(&self) -> dag::TaskId<'id>;

    /// Run the schedulable task.
    ///
    /// The outputs of the dependencies are used as inputs.
    ///
    /// Running the task does not require a mutable borrow,
    /// since we only swap out the internal state which is
    /// protected using interior mutability.
    ///
    /// A schedulable task can only run exactly once,
    /// since the inner task is consumed and only the output
    /// or error is kept.
    ///
    /// Users must not manually run the task before all
    /// dependencies have completed.
    fn run(&self, execution: &Execution<'id>) -> Option<TaskOutputFut<'id>>;

    /// Returns the name of the schedulable task
    fn name(&self) -> &str;

    /// Returns the user-provided metadata of this task.
    fn metadata(&self) -> &L;

    /// Returns the color of this task for rendering.
    fn color(&self) -> &Option<crate::render::Rgba>;

    /// Returns the dependencies of the schedulable task
    fn dependencies(&self) -> &[dag::TaskId<'id>];

    /// Indicates if the schedulable task is ready for execution.
    ///
    /// A task is ready if all its dependencies succeeded.
    fn is_ready(&self, execution: &Execution<'id>) -> bool {
        self.state(execution).is_pending()
            && self
                .dependencies()
                .iter()
                .all(|&task_id| execution.state(task_id).did_succeed())
    }

    /// The `running_time` time of the task.
    ///
    /// If the task has not yet completed, `None` is returned.
    fn running_time(&self, execution: &Execution<'id>) -> Option<Duration> {
        match (self.started_at(execution), self.completed_at(execution)) {
            (Some(s), Some(e)) => Some(e.duration_since(s)),
            _ => None,
        }
    }

    /// The queue time of the task.
    fn queue_time(&self, execution: &Execution<'id>) -> Duration {
        match self.started_at(execution) {
            Some(s) => s.duration_since(self.created_at()),
            None => self.created_at().elapsed(),
        }
    }
}

impl<'id, L: 'id> std::fmt::Debug for dyn Schedulable<'id, L> + '_ {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.signature())
    }
}

impl<'id, L: 'id> std::fmt::Display for dyn Schedulable<'id, L> + '_ {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.signature())
    }
}

impl<'id, L: 'id> Hash for dyn Schedulable<'id, L> + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.index().hash(state);
    }
}

impl<'id, L: 'id> PartialEq for dyn Schedulable<'id, L> + '_ {
    fn eq(&self, other: &Self) -> bool {
        std::cmp::PartialEq::eq(&self.index(), &other.index())
    }
}

impl<'id, L: 'id> Eq for dyn Schedulable<'id, L> + '_ {}

/// A task schedule based on a DAG of task nodes.
///
/// The metadata type `L` is provided by the caller and can be used by policies (e.g. priority
/// scheduling) or higher-level orchestration (e.g. teardown planning). If you do not need
/// metadata, use `()`.
///
/// # Example
///
/// ```
/// use futures::executor;
/// use taski::{make_guard, PolicyExecutor, Schedule, TaskResult};
///
/// async fn add(lhs: i32, rhs: i32) -> TaskResult<i32> {
///     Ok(lhs + rhs)
/// }
///
/// fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///     executor::block_on(async {
///         make_guard!(guard);
///         let mut schedule: Schedule<'_, ()> = Schedule::new(guard);
///
///         let one = schedule.add_input(1_i32);
///         let two = schedule.add_input(2_i32);
///         let three = schedule.add_closure(add, (one, two))?;
///
///         let mut executor = PolicyExecutor::fifo(schedule);
///         executor.run().await?;
///
///         assert_eq!(executor.execution().output_ref(three).copied(), Some(3));
///         Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
///     })
/// }
/// ```
#[derive(Debug)]
pub struct Schedule<'id, L: 'id> {
    _guard: generativity::Id<'id>,
    #[expect(
        clippy::struct_field_names,
        reason = "every type that carries a schedule's id names the field `schedule_id`"
    )]
    schedule_id: u64,
    pub(crate) dag: DAG<task::Ref<'id, L>>,
}

impl<'id, L: 'id> Schedule<'id, L> {
    /// Creates an empty schedule branded by the given guard.
    ///
    /// The guard brands all handles created from this schedule, preventing cross-schedule mixing.
    #[must_use]
    pub fn new(guard: Guard<'id>) -> Self {
        Self {
            _guard: guard.into(),
            schedule_id: NEXT_SCHEDULE_ID.fetch_add(1, Ordering::Relaxed),
            dag: DAG::default(),
        }
    }

    #[must_use]
    pub(crate) fn schedule_id(&self) -> u64 {
        self.schedule_id
    }

    #[must_use]
    pub(crate) fn task_id(&self, idx: dag::Idx) -> dag::TaskId<'id> {
        dag::TaskId::new(self.schedule_id, idx)
    }

    /// Returns the ids of all tasks, each after the tasks it depends on.
    #[expect(
        clippy::missing_panics_doc,
        reason = "the toposort cannot fail: an edge only ever points to a node added after it"
    )]
    #[must_use]
    pub fn task_ids_in_topological_order(&self) -> Vec<dag::TaskId<'id>> {
        #[expect(clippy::expect_used, reason = "schedules are dags by construction")]
        let nodes = pg::algo::toposort(&self.dag, None).expect("schedule is a dag");
        nodes
            .into_iter()
            .map(|idx| dag::TaskId::new(self.schedule_id, idx))
            .collect()
    }

    /// Returns the ids of all tasks, each before the tasks it depends on.
    #[must_use]
    pub fn task_ids_in_reverse_topological_order(&self) -> Vec<dag::TaskId<'id>> {
        let mut ids = self.task_ids_in_topological_order();
        ids.reverse();
        ids
    }

    /// Groups the ids of all tasks into layers, each task after every task that depends on it.
    ///
    /// The first layer holds the tasks nothing depends on, and each later layer the tasks whose
    /// dependants all lie in earlier layers, so the layers can be torn down in order. Each layer
    /// is sorted by node index.
    #[must_use]
    pub fn task_ids_in_reverse_topological_layers(&self) -> Vec<Vec<dag::TaskId<'id>>> {
        let node_count = self.dag.node_count();
        // Nodes are never removed, so `node_indices` yields every index from zero in order and
        // a node's index is its position here.
        let mut remaining_dependant_counts: Vec<usize> = self
            .dag
            .node_indices()
            .map(|idx| {
                self.dag
                    .neighbors_directed(idx, pg::Direction::Outgoing)
                    .count()
            })
            .collect();

        let mut layers = Vec::new();
        let mut processed_count = 0_usize;

        let mut current: Vec<pg::graph::NodeIndex<usize>> = self
            .dag
            .node_indices()
            .zip(&remaining_dependant_counts)
            .filter(|(_, remaining)| **remaining == 0)
            .map(|(idx, _)| idx)
            .collect();
        current.sort_by_key(|idx| idx.index());

        while !current.is_empty() {
            processed_count = processed_count.saturating_add(current.len());
            layers.push(
                current
                    .iter()
                    .copied()
                    .map(|idx| dag::TaskId::new(self.schedule_id, idx))
                    .collect(),
            );

            let mut next = Vec::new();
            for idx in current {
                for dependency_idx in self.dag.neighbors_directed(idx, pg::Direction::Incoming) {
                    if let Some(remaining) =
                        remaining_dependant_counts.get_mut(dependency_idx.index())
                    {
                        *remaining = remaining.saturating_sub(1);
                        if *remaining == 0 {
                            next.push(dependency_idx);
                        }
                    }
                }
            }

            next.sort_by_key(|idx| idx.index());
            current = next;
        }

        if processed_count != node_count {
            return vec![self.task_ids_in_reverse_topological_order()];
        }

        layers
    }

    /// Add a task to the graph, attaching user-provided metadata.
    ///
    /// Metadata is optional user-provided data that can be used by scheduling policies.
    ///
    /// Dependencies for the task must be references to tasks that
    /// have already been added to the schedule and match the arguments
    /// of the added task.
    ///
    /// # Errors
    /// - If a dependency belongs to a different schedule.
    /// - If a dependency is not contained in the schedule.
    pub fn add_node_with_metadata<I, O, T, D>(
        &mut self,
        task: T,
        deps: D,
        metadata: L,
    ) -> Result<dag::Handle<'id, O>, BuildError>
    where
        T: task::Task<I, O> + Send + Sync + 'static,
        D: Dependencies<'id, I> + Send + Sync + 'id,
        I: std::fmt::Debug + Send + 'static,
        O: std::fmt::Debug + Send + 'static,
        L: std::fmt::Debug + Send + Sync + 'id,
    {
        let index = dag::TaskId::new(self.schedule_id, dag::Idx::new(self.dag.node_count()));
        let dependency_task_ids = deps.task_ids();
        for &dep_task_id in &dependency_task_ids {
            if dep_task_id.schedule_id() != self.schedule_id {
                return Err(BuildError::DifferentScheduleDependency);
            }
            if !self.dag.contains_node(dep_task_id.idx()) {
                return Err(BuildError::MissingDependency);
            }
        }

        let node = Arc::new(task::Node::new(
            task,
            deps,
            dependency_task_ids,
            metadata,
            index,
        ));
        let node_index = self.dag.add_node(node.clone());
        if node_index != index.idx() {
            log::error!("node index mismatch");
        }

        // add edges to dependencies
        for &dep_task_id in node.dependencies() {
            self.dag.add_edge(dep_task_id.idx(), node_index, ());
        }

        Ok(dag::Handle::new(index))
    }

    /// Add an async closure to the graph, attaching user-provided metadata.
    ///
    /// Using closures rather than tasks (`Task1`, `Task2` etc.) is more convenient
    /// for smaller functions, but not as powerful.
    /// In comparison, implementing the `Task` family of traits allows using a
    /// custom `name` (rather than `std::fmt::Debug`) and `color` for rendering.
    ///
    /// Dependencies for the task must be references to tasks that
    /// have already been added to the schedule and match the arguments
    /// of the added task.
    ///
    /// # Errors
    /// - If a dependency belongs to a different schedule.
    /// - If a dependency is not contained in the schedule.
    pub fn add_closure_with_metadata<C, I, O, D>(
        &mut self,
        closure: C,
        deps: D,
        metadata: L,
    ) -> Result<dag::Handle<'id, O>, BuildError>
    where
        C: task::Closure<I, O> + Send + Sync + 'static,
        D: Dependencies<'id, I> + Send + Sync + 'id,
        // I: Send + 'static,
        I: std::fmt::Debug + Send + 'static,
        O: std::fmt::Debug + Send + 'static,
        L: std::fmt::Debug + Send + Sync + 'id,
    {
        let index = dag::TaskId::new(self.schedule_id, dag::Idx::new(self.dag.node_count()));
        let closure = Box::new(closure);
        let dependency_task_ids = deps.task_ids();
        for &dep_task_id in &dependency_task_ids {
            if dep_task_id.schedule_id() != self.schedule_id {
                return Err(BuildError::DifferentScheduleDependency);
            }
            if !self.dag.contains_node(dep_task_id.idx()) {
                return Err(BuildError::MissingDependency);
            }
        }

        let node = Arc::new(task::Node::closure(
            closure,
            deps,
            dependency_task_ids,
            metadata,
            index,
        ));
        let node_index = self.dag.add_node(node.clone());
        if node_index != index.idx() {
            log::error!("node index mismatch");
        }
        for &dep_task_id in node.dependencies() {
            self.dag.add_edge(dep_task_id.idx(), node_index, ());
        }
        Ok(dag::Handle::new(index))
    }

    /// Add an input value without any dependencies to be used by other tasks,
    /// attaching user-provided metadata.
    #[expect(
        clippy::missing_panics_doc,
        reason = "adding an input cannot fail, since an input has no dependencies"
    )]
    pub fn add_input_with_metadata<O>(&mut self, input: O, metadata: L) -> dag::Handle<'id, O>
    where
        O: std::fmt::Debug + Send + Sync + 'static,
        L: std::fmt::Debug + Send + Sync + 'id,
    {
        #[expect(clippy::expect_used, reason = "inputs cannot have dependencies")]
        self.add_node_with_metadata(task::Input::from(input), (), metadata)
            .expect("add input")
    }

    /// Marks all dependants as failed.
    ///
    /// Optionally also marks all dependencies as failed if they have
    /// no pending dependants.
    ///
    /// TODO: is this correct and sufficient?
    /// TODO: really test this...
    pub fn fail_dependants(
        &mut self,
        execution: &mut Execution<'id>,
        root: dag::TaskId<'id>,
    ) -> Vec<dag::TaskId<'id>> {
        let mut queue = vec![root];
        let mut processed = HashSet::new();
        processed.insert(root);

        let mut failed = Vec::new();

        while let Some(idx) = queue.pop() {
            for dependant_idx in self
                .dag
                .neighbors_directed(idx.idx(), pg::Direction::Outgoing)
            {
                let dependant_idx = dag::TaskId::new(self.schedule_id, dependant_idx);
                if !processed.insert(dependant_idx) {
                    continue;
                }

                let dependant = &self.dag[dependant_idx.idx()];
                if dependant.state(execution).is_pending() {
                    dependant.fail(execution, task::Error::new(Error::FailedDependency));
                    failed.push(dependant_idx);
                }

                queue.push(dependant_idx);
            }
        }

        failed
    }

    /// Iterator over all ready tasks in the schedule.
    ///
    /// A task is ready if all of its dependencies have successfully completed,
    /// such that all inputs are available to the task.
    pub fn ready<'a>(
        &'a self,
        execution: &'a Execution<'id>,
    ) -> impl Iterator<Item = dag::TaskId<'id>> + 'a {
        self.dag
            .node_indices()
            .filter(|idx| self.dag[*idx].is_ready(execution))
            .map(|idx| dag::TaskId::new(self.schedule_id, idx))
    }

    /// Iterator over all running tasks in the schedule.
    ///
    /// A task is in the `Running` state if it has been scheduled and its
    /// task future is being awaited.
    pub fn running<'a>(
        &'a self,
        execution: &'a Execution<'id>,
    ) -> impl Iterator<Item = dag::TaskId<'id>> + 'a {
        self.dag
            .node_indices()
            .filter(|idx| self.dag[*idx].state(execution).is_running())
            .map(|idx| dag::TaskId::new(self.schedule_id, idx))
    }

    /// Returns a reference to the task node.
    ///
    /// This is primarily useful for introspection (e.g. policies and diagnostics).
    #[must_use]
    pub fn task(&self, task_id: dag::TaskId<'id>) -> &task::Ref<'id, L> {
        &self.dag[task_id.idx()]
    }

    /// Returns the metadata associated with the given task.
    #[must_use]
    pub fn task_metadata(&self, task_id: dag::TaskId<'id>) -> &L {
        self.task(task_id).metadata()
    }

    /// Returns the state of a task in the given execution.
    #[must_use]
    pub fn task_state(&self, execution: &Execution<'id>, task_id: dag::TaskId<'id>) -> task::State {
        self.task(task_id).state(execution)
    }
}

impl<'id> Schedule<'id, ()> {
    /// Add a task to the graph.
    ///
    /// This is a convenience wrapper around [`Self::add_node_with_metadata`] that uses `()` as the
    /// default metadata.
    ///
    /// # Errors
    /// - If a dependency belongs to a different schedule.
    /// - If a dependency is not contained in the schedule.
    pub fn add_node<I, O, T, D>(
        &mut self,
        task: T,
        deps: D,
    ) -> Result<dag::Handle<'id, O>, BuildError>
    where
        T: task::Task<I, O> + Send + Sync + 'static,
        D: Dependencies<'id, I> + Send + Sync + 'id,
        I: std::fmt::Debug + Send + 'static,
        O: std::fmt::Debug + Send + 'static,
    {
        self.add_node_with_metadata(task, deps, ())
    }

    /// Add an async closure to the graph.
    ///
    /// This is a convenience wrapper around [`Self::add_closure_with_metadata`] that uses `()` as
    /// the default metadata.
    ///
    /// # Errors
    /// - If a dependency belongs to a different schedule.
    /// - If a dependency is not contained in the schedule.
    pub fn add_closure<C, I, O, D>(
        &mut self,
        closure: C,
        deps: D,
    ) -> Result<dag::Handle<'id, O>, BuildError>
    where
        C: task::Closure<I, O> + Send + Sync + 'static,
        D: Dependencies<'id, I> + Send + Sync + 'id,
        I: std::fmt::Debug + Send + 'static,
        O: std::fmt::Debug + Send + 'static,
    {
        self.add_closure_with_metadata(closure, deps, ())
    }

    /// Add an input value without any dependencies to be used by other tasks.
    ///
    /// This is a convenience wrapper around [`Self::add_input_with_metadata`] that uses `()` as the
    /// default metadata.
    pub fn add_input<O>(&mut self, input: O) -> dag::Handle<'id, O>
    where
        O: std::fmt::Debug + Send + Sync + 'static,
    {
        self.add_input_with_metadata(input, ())
    }
}
