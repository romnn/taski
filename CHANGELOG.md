# Changelog

## Unreleased

- **`Error` forwards only `Display` and `source()`.** It derives its implementation now, so the
  deprecated `Error::description` returns the standard text and `Error::cause` returns `source()`,
  instead of forwarding to the wrapped error.
- **`Policy::on_task_finished` is called only for tasks that were started.** Tasks that fail because
  a dependency failed no longer reach it, so a policy that counts running tasks keeps its limits.
- **Tasks that become ready together run in the order they were added.** `PolicyExecutor::fifo` ran
  the dependants of a finished task in reverse. Among tasks of equal priority, `PolicyExecutor::priority`
  now starts the one that became ready first, where it started the last one.
- **`Execution::error` returns the error that a task failed with.** It could not be read after the run.
- **A panic in a task fails that task instead of unwinding out of `PolicyExecutor::run`.** Its error is
  a `task::PanicError` with the panic message, its dependants fail, and all other tasks run on.
- **Large schedules run faster.** The priority policy no longer compares every ready task for each
  task it starts, and the run loop no longer searches all running or all failed tasks.
