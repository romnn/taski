use async_dag::Graph;
use color_eyre::eyre;

// Example taken from: https://github.com/chubei-oppen/async_dag

async fn sum(lhs: i32, rhs: i32) -> i32 {
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    lhs + rhs
}

pub async fn run() -> eyre::Result<Option<i32>> {
    let mut graph = Graph::new();
    // The closures are not run yet.
    let one = graph.add_task(|| async { 1 });
    let two = graph.add_task(|| async { 2 });
    let four = graph.add_task(|| async { 4 });

    // sets one as three's first parameter
    let three = graph.add_child_task(one, sum, 0)?;

    // sets two as three's second parameter
    graph.update_dependency(two, three, 1)?;

    // sets three as seven's first parameter
    let seven = graph.add_child_task(three, sum, 0)?;

    // sets four as seven's second parameter
    graph.update_dependency(four, seven, 1)?;

    // Runs all the tasks with maximum possible parallelism.
    graph.run().await;

    Ok(graph.get_value::<i32>(seven))
}

#[cfg(test)]
mod tests {
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn it_works() {
        assert_eq!(super::run().await.unwrap(), Some(7));
    }
}
