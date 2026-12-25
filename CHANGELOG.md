# Changelog

## Unreleased

- **`Error` forwards only `Display` and `source()`.** It derives its implementation now, so the
  deprecated `Error::description` returns the standard text and `Error::cause` returns `source()`,
  instead of forwarding to the wrapped error.
- **The future of `PolicyExecutor::run` is `Send`, so a schedule can run inside `tokio::spawn`.** The
  futures of closure tasks, and `task::Fut`, must be `Send` for this, as those of the `TaskN` traits
  already were: a closure task that holds an `Rc` across an `.await` no longer compiles.
- **`Policy::on_task_finished` is called only for tasks that were started.** Tasks that fail because
  a dependency failed no longer reach it, so a policy that counts running tasks keeps its limits.
- **`Schedule::add_input` no longer formats the whole value to name the input.** The name shows the first
  20 characters of the value's `Debug` output, where it showed the first and the last ten.
- **Tasks that become ready together run in the order they were added.** `PolicyExecutor::fifo` ran
  the dependants of a finished task in reverse. Among tasks of equal priority, `PolicyExecutor::priority`
  now starts the one that became ready first, where it started the last one.
- **`Execution::error` returns the error that a task failed with.** It could not be read after the run.
- **A panic in a task fails that task instead of unwinding out of `PolicyExecutor::run`.** Its error is
  a `task::PanicError` with the panic message, its dependants fail, and all other tasks run on.
- **Large schedules run faster.** The priority policy no longer compares every ready task for each
  task it starts, and the run loop no longer searches all running or all failed tasks.
- **`PolicyExecutor::run` can be called again after a timeout or a dropped run.** It goes on with the
  tasks that have not started, and fails the ones that were running with
  `schedule::Error::Interrupted`, a new variant that an exhaustive `match` must cover. The `RunReport`
  counts all tasks of the schedule, those of earlier runs included.
