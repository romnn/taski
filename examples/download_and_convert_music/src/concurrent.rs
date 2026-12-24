use crate::{CombineAudio, Download, Label, Options};

use color_eyre::eyre;
use std::sync::Arc;
use std::time::Instant;
use taski::PolicyExecutor;
use tempfile::TempDir;

pub async fn run(options: Options) -> eyre::Result<()> {
    let start = Instant::now();
    let tmp_dir = Arc::new(TempDir::new()?);

    let Options {
        first_url,
        second_url,
        output_path,
    } = options;

    let download = Download {
        tmp_dir: tmp_dir.clone(),
        client: reqwest::Client::new(),
    };

    let combine = CombineAudio {
        tmp_dir: tmp_dir.clone(),
    };

    taski::make_guard!(guard);
    let mut graph = taski::Schedule::new(guard);
    let i1 = graph.add_input_with_metadata((first_url, "audio1.mp3".to_string()), Label::Input);
    let i2 = graph.add_input_with_metadata((second_url, "audio2.mp3".to_string()), Label::Input);

    let d1 = graph.add_node_with_metadata(download.clone(), (i1,), Label::Download)?;
    let d2 = graph.add_node_with_metadata(download.clone(), (i2,), Label::Download)?;

    let result = graph.add_node_with_metadata(combine, (d1, d2), Label::Combine)?;

    let mut executor = PolicyExecutor::fifo(graph);

    // run all tasks
    executor.run().await?;

    if super::should_render() {
        let path = super::manifest_dir().join("concurrent_graph.svg");
        println!("rendering graph to {}", path.display());
        executor.schedule().render_to(path)?;

        let path = super::manifest_dir().join("concurrent_trace.svg");
        println!("rendering trace to {}", path.display());
        executor.trace().render_to(path)?;
    }

    // The first failed task in this order is the cause of the others' failures.
    for task_id in executor.schedule().task_ids_in_topological_order() {
        if let Some(err) = executor.execution().error(task_id) {
            let name = executor.schedule().task(task_id).name();
            eyre::bail!("{name} failed: {err:?}");
        }
    }

    // copy to example dir so we can test
    if let Some(path) = output_path
        && let Some(output_path) = executor.execution().output_ref(result).cloned()
    {
        tokio::fs::copy(output_path, path).await?;
    }

    println!("completed in {:.2?}", start.elapsed());
    Ok(())
}
