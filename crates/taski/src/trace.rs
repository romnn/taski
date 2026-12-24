//! Execution tracing.
//!
//! A [`Trace`] records timing information for tasks executed by a [`crate::PolicyExecutor`].
//!
//! When the `render` feature is enabled, traces can also be rendered as SVG.

use crate::dag;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{Level, Span};

/// A traced task.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    /// Human-readable label used for debugging and rendering.
    pub label: String,
    /// Optional color used by the `render` feature.
    #[cfg(feature = "render")]
    pub color: Option<crate::render::Rgba>,
    /// Start time.
    pub start: Instant,
    /// End time.
    pub end: Instant,
}

impl Task {
    /// Duration of the traced task.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.end.saturating_duration_since(self.start)
    }
}

/// An execution trace of tasks.
#[derive(Debug)]
pub struct Trace<T> {
    /// Wall-clock start time of the trace.
    pub start_time: Instant,
    /// Completed tasks and their traced timing information.
    pub tasks: Vec<(T, Task)>,
}

impl<T> Default for Trace<T>
where
    T: std::hash::Hash + std::fmt::Debug + std::cmp::Ord + Eq,
{
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

pub mod iter {
    //! Trace iterators.
    //!
    //! The main iterator is [`ConcurrentIter`], which yields the set of tasks that were running at
    //! each event boundary (task start/end).

    use std::collections::HashSet;
    use std::time::Instant;

    enum Event {
        Start(Instant),
        End(Instant),
    }

    impl Event {
        /// Returns the timestamp associated with this event.
        pub fn time(&self) -> &Instant {
            match self {
                Self::Start(t) | Self::End(t) => t,
            }
        }
    }

    /// An iterator over all combinations of concurrent tasks of a trace.
    pub struct ConcurrentIter<'a, T> {
        events: std::vec::IntoIter<(&'a T, Event)>,
        running: HashSet<T>,
    }

    impl<'a, T> ConcurrentIter<'a, T> {
        /// Creates a new iterator over concurrency sets for the given trace tasks.
        pub fn new(tasks: &'a [(T, super::Task)]) -> Self {
            let mut events: Vec<_> = tasks
                .iter()
                .flat_map(|(k, t)| [(k, Event::Start(t.start)), (k, Event::End(t.end))])
                .collect();

            events.sort_by_key(|(_, event)| *event.time());
            Self {
                events: events.into_iter(),
                running: HashSet::new(),
            }
        }
    }

    impl<T> Iterator for ConcurrentIter<'_, T>
    where
        T: std::hash::Hash + Eq + Clone,
    {
        type Item = HashSet<T>;

        fn next(&mut self) -> Option<Self::Item> {
            let (k, event) = self.events.next()?;
            match event {
                Event::Start(_) => {
                    self.running.insert(k.clone());
                }
                Event::End(_) => {
                    self.running.remove(k);
                }
            }
            // TODO: use streaming iterators? but then move this into testing only to not add a
            // large dependency
            Some(self.running.clone())
        }
    }
}

impl<T> Trace<T> {
    /// Creates an empty trace.
    #[must_use]
    #[inline]
    pub fn new() -> Self {
        Self {
            start_time: Instant::now(),
            tasks: Vec::new(),
        }
    }

    /// Sort tasks in this trace based on their starting time
    pub fn sort_chronologically(&mut self) {
        // NOTE: this uses a stable sorting algorithm, i.e., it does not alter the order of
        // tasks that started at the same time.
        self.tasks.sort_by_key(|(_, Task { start, .. })| *start);
    }

    /// Iterator over all concurrent tasks
    #[must_use]
    pub fn iter_concurrent(&self) -> iter::ConcurrentIter<'_, T>
    where
        T: std::hash::Hash + Eq + Clone,
    {
        iter::ConcurrentIter::new(&self.tasks)
    }

    /// Maximum number of tasks that ran concurrently.
    #[must_use]
    pub fn max_concurrent(&self) -> usize
    where
        T: std::hash::Hash + Eq + Clone,
    {
        self.iter_concurrent()
            .map(|concurrent| concurrent.len())
            .max()
            .unwrap_or_default()
    }
}

/// The task that tracing hooks are called for.
#[derive(Clone, Debug)]
pub struct TaskContext<'id, L> {
    /// The id of the task in its schedule.
    pub task_id: dag::TaskId<'id>,
    /// The task node.
    pub task: crate::task::Ref<'id, L>,
    /// The time the task may run, or `None` if it is unbounded.
    pub timeout: Option<Duration>,
}

impl<'id, L> TaskContext<'id, L> {
    /// Returns the task's name.
    #[must_use]
    pub fn task_name(&self) -> &str {
        self.task.name()
    }

    /// Returns the metadata the task was added with.
    #[must_use]
    pub fn metadata(&self) -> &L {
        self.task.metadata()
    }

    /// Returns the ids of the tasks this task takes its inputs from.
    #[must_use]
    pub fn dependencies(&self) -> &[dag::TaskId<'id>] {
        self.task.dependencies()
    }

    /// Returns the time the task may run, or `None` if it is unbounded.
    #[must_use]
    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    /// Returns the color the task is rendered in.
    #[cfg(feature = "render")]
    #[must_use]
    pub fn color(&self) -> &Option<crate::render::Rgba> {
        self.task.color()
    }
}

/// How a task finished.
#[derive(Clone, Copy, Debug)]
pub enum TaskResultKind<'a> {
    /// The task returned an output.
    Succeeded,
    /// The task ran longer than its timeout and was failed.
    TimedOut {
        /// The timeout the task exceeded.
        timeout: Duration,
    },
    /// The task returned an error or panicked.
    Failed {
        /// The error the task failed with.
        err: &'a crate::task::Error,
    },
}

/// Creates the tracing span a task runs in.
pub trait MakeSpan<'id, L>: Clone + Send + Sync + 'id {
    /// Creates the span for `task`, which the task's future is instrumented with.
    fn make_span(&mut self, task: &TaskContext<'id, L>) -> Span;
}

/// Observes a task as it starts.
pub trait OnTaskStart<'id, L>: Clone + Send + Sync + 'id {
    /// Called when `task` starts, with the span it runs in.
    fn on_start(&mut self, task: &TaskContext<'id, L>, span: &Span);
}

/// Observes a task as it finishes.
pub trait OnTaskResult<'id, L>: Clone + Send + Sync + 'id {
    /// Called when a started `task` finishes, with how it finished and the span it ran in: its
    /// future returned or panicked, or its timeout expired.
    fn on_result(&mut self, task: &TaskContext<'id, L>, result: TaskResultKind<'_>, span: &Span);
}

/// The tracing hooks an executor calls for each task it starts.
///
/// A dependant skipped because a prerequisite failed never starts, so it gets no span and no
/// callbacks. A task still in flight when the executor-wide deadline cancels the run got its span
/// and [`OnTaskStart::on_start`], but no [`OnTaskResult::on_result`].
///
/// [`TaskTraceLayer`] implements it from one [`MakeSpan`], [`OnTaskStart`] and [`OnTaskResult`]
/// each.
pub trait TaskTrace<'id, L>: Clone + Send + Sync + 'id {
    /// Creates the span `task` runs in, as [`MakeSpan::make_span`] does.
    fn make_span(&mut self, task: &TaskContext<'id, L>) -> Span;
    /// Called when `task` starts, as [`OnTaskStart::on_start`] is.
    fn on_start(&mut self, task: &TaskContext<'id, L>, span: &Span);
    /// Called when `task` finishes, as [`OnTaskResult::on_result`] is.
    fn on_result(&mut self, task: &TaskContext<'id, L>, result: TaskResultKind<'_>, span: &Span);
}

/// An [`OnTaskStart`] that does nothing.
#[derive(Debug, Clone, Default)]
pub struct NoopOnTaskStart;

impl<'id, L> OnTaskStart<'id, L> for NoopOnTaskStart {
    fn on_start(&mut self, _task: &TaskContext<'id, L>, _span: &Span) {}
}

/// An [`OnTaskResult`] that does nothing.
#[derive(Debug, Clone, Default)]
pub struct NoopOnTaskResult;

impl<'id, L> OnTaskResult<'id, L> for NoopOnTaskResult {
    fn on_result(
        &mut self,
        _task: &TaskContext<'id, L>,
        _result: TaskResultKind<'_>,
        _span: &Span,
    ) {
    }
}

/// A [`MakeSpan`] that runs every task in a disabled span.
#[derive(Debug, Clone, Default)]
pub struct NoopMakeSpan;

impl<'id, L> MakeSpan<'id, L> for NoopMakeSpan {
    fn make_span(&mut self, _task: &TaskContext<'id, L>) -> Span {
        Span::none()
    }
}

/// A [`MakeSpan`] that creates a `taski.task` span named after the task.
///
/// The span records the task's index and name, an `otel.name` of `taski::<name>`, and a
/// `perfetto.track_name`, so a Perfetto trace shows each task on a track of its own. It is created
/// at [`Level::TRACE`] unless configured otherwise.
#[derive(Debug, Clone)]
pub struct DefaultMakeSpan {
    level: Level,
    perfetto_track_name: Option<Arc<str>>,
    perfetto_slice_name_task_name: bool,
}

impl Default for DefaultMakeSpan {
    fn default() -> Self {
        Self {
            level: Level::TRACE,
            perfetto_track_name: None,
            perfetto_slice_name_task_name: false,
        }
    }
}

impl DefaultMakeSpan {
    /// Creates spans at [`Level::TRACE`], each on the track of its task.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the level the spans are created at.
    #[must_use]
    pub fn level(mut self, level: Level) -> Self {
        self.level = level;
        self
    }

    /// Puts every span on the Perfetto track `track_name` instead of the track of its task.
    #[must_use]
    pub fn perfetto_track_name(mut self, track_name: impl Into<Arc<str>>) -> Self {
        self.perfetto_track_name = Some(track_name.into());
        self
    }

    /// Sets the Perfetto track every span goes on, or `None` for the track of its task.
    pub fn set_perfetto_track_name(&mut self, track_name: Option<Arc<str>>) {
        self.perfetto_track_name = track_name;
    }

    /// Whether to set each span's `perfetto.slice_name` field to its task's name.
    ///
    /// Every span carries `otel.name = "taski::<task>"` either way; which name a subscriber
    /// shows is up to it.
    #[must_use]
    pub fn perfetto_slice_name_task_name(mut self, enabled: bool) -> Self {
        self.perfetto_slice_name_task_name = enabled;
        self
    }

    /// Sets whether to set each span's `perfetto.slice_name` field to its task's name.
    pub fn set_perfetto_slice_name_task_name(&mut self, enabled: bool) {
        self.perfetto_slice_name_task_name = enabled;
    }
}

impl<'id, L> MakeSpan<'id, L> for DefaultMakeSpan
where
    L: 'id,
{
    fn make_span(&mut self, task: &TaskContext<'id, L>) -> Span {
        let task_index = task.task_id.idx().index();
        let task_name = task.task_name();
        let otel_name = format!("taski::{task_name}");

        let track_name = self.perfetto_track_name.as_deref().unwrap_or(task_name);

        macro_rules! make_span {
            ($level:expr) => {{
                tracing::span!(
                    $level,
                    "taski.task",
                    task_index,
                    task_name = %task_name,
                    {"perfetto.track_name"} = %track_name,
                    {"otel.name"} = %otel_name
                )
            }};
        }

        macro_rules! make_span_with_slice_name {
            ($level:expr) => {{
                tracing::span!(
                    $level,
                    "taski.task",
                    task_index,
                    task_name = %task_name,
                    {"perfetto.track_name"} = %track_name,
                    {"perfetto.slice_name"} = %task_name,
                    {"otel.name"} = %otel_name
                )
            }};
        }

        if self.perfetto_slice_name_task_name {
            return match self.level {
                Level::ERROR => make_span_with_slice_name!(Level::ERROR),
                Level::WARN => make_span_with_slice_name!(Level::WARN),
                Level::INFO => make_span_with_slice_name!(Level::INFO),
                Level::DEBUG => make_span_with_slice_name!(Level::DEBUG),
                Level::TRACE => make_span_with_slice_name!(Level::TRACE),
            };
        }

        match self.level {
            Level::ERROR => make_span!(Level::ERROR),
            Level::WARN => make_span!(Level::WARN),
            Level::INFO => make_span!(Level::INFO),
            Level::DEBUG => make_span!(Level::DEBUG),
            Level::TRACE => make_span!(Level::TRACE),
        }
    }
}

/// A [`TaskTrace`] made of a [`MakeSpan`], an [`OnTaskStart`] and an [`OnTaskResult`].
#[derive(Debug, Clone)]
pub struct TaskTraceLayer<M, S, R> {
    make_span: M,
    on_start: S,
    on_result: R,
}

/// Runs each task in a [`DefaultMakeSpan`] span and observes nothing else.
pub type DefaultTaskTraceLayer = TaskTraceLayer<DefaultMakeSpan, NoopOnTaskStart, NoopOnTaskResult>;
/// Traces nothing.
pub type NoopTaskTraceLayer = TaskTraceLayer<NoopMakeSpan, NoopOnTaskStart, NoopOnTaskResult>;

impl Default for DefaultTaskTraceLayer {
    fn default() -> Self {
        Self {
            make_span: DefaultMakeSpan::default(),
            on_start: NoopOnTaskStart,
            on_result: NoopOnTaskResult,
        }
    }
}

impl Default for NoopTaskTraceLayer {
    fn default() -> Self {
        Self {
            make_span: NoopMakeSpan,
            on_start: NoopOnTaskStart,
            on_result: NoopOnTaskResult,
        }
    }
}

impl DefaultTaskTraceLayer {
    /// Creates the default layer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl NoopTaskTraceLayer {
    /// Creates a layer that traces nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl<M, S, R> TaskTraceLayer<M, S, R> {
    /// Returns the span factory, to reconfigure it in place.
    pub fn make_span_mut(&mut self) -> &mut M {
        &mut self.make_span
    }

    /// Replaces the span factory.
    #[must_use]
    pub fn make_span<M2>(self, make_span: M2) -> TaskTraceLayer<M2, S, R> {
        TaskTraceLayer {
            make_span,
            on_start: self.on_start,
            on_result: self.on_result,
        }
    }

    /// Replaces the hook called when a task starts.
    #[must_use]
    pub fn on_start<S2>(self, on_start: S2) -> TaskTraceLayer<M, S2, R> {
        TaskTraceLayer {
            make_span: self.make_span,
            on_start,
            on_result: self.on_result,
        }
    }

    /// Replaces the hook called when a task finishes.
    #[must_use]
    pub fn on_result<R2>(self, on_result: R2) -> TaskTraceLayer<M, S, R2> {
        TaskTraceLayer {
            make_span: self.make_span,
            on_start: self.on_start,
            on_result,
        }
    }
}

impl<'id, L, M, S, R> TaskTrace<'id, L> for TaskTraceLayer<M, S, R>
where
    L: 'id,
    M: MakeSpan<'id, L>,
    S: OnTaskStart<'id, L>,
    R: OnTaskResult<'id, L>,
{
    fn make_span(&mut self, task: &TaskContext<'id, L>) -> Span {
        self.make_span.make_span(task)
    }

    fn on_start(&mut self, task: &TaskContext<'id, L>, span: &Span) {
        self.on_start.on_start(task, span);
    }

    fn on_result(&mut self, task: &TaskContext<'id, L>, result: TaskResultKind<'_>, span: &Span) {
        self.on_result.on_result(task, result, span);
    }
}
