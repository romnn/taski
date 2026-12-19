use color_eyre::eyre;
use taski::{PolicyExecutor, Schedule, TaskResult};

async fn sum_two_numbers(lhs: i32, rhs: i32) -> TaskResult<i32> {
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    Ok(lhs + rhs)
}

pub async fn run() -> eyre::Result<Option<i32>> {
    taski::make_guard!(guard);
    let mut graph = Schedule::new(guard);
    let one = graph.add_input(1);
    let two = graph.add_input(2);
    // note: `add_input` could also be written as a closure
    let four = graph.add_closure(|| async move { Ok(4) }, ())?;

    let closure = move |a, b| async move {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        Ok(a + b)
    };

    // sets one and two as three's dependencies (arguments)
    // `add_closure` works for local async closures
    let three = graph.add_closure(closure, (one, two))?;

    // sets three and four as seven's dependencies (arguments)
    // `add_closure` also works with `async fn`
    let seven = graph.add_closure(sum_two_numbers, (three, four))?;

    let mut executor = PolicyExecutor::fifo(graph);
    executor.run().await?;

    // optional: render the DAG graph and an execution trace.
    super::render(&executor, "closures")?;

    Ok(executor.execution().output_ref(seven).copied())
}

#[cfg(test)]
mod tests {
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn it_works() {
        assert_eq!(super::run().await.unwrap(), Some(7));
    }
}
