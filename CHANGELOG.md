# Changelog

## Unreleased

- **`Error` forwards only `Display` and `source()`.** It derives its implementation now, so the
  deprecated `Error::description` returns the standard text and `Error::cause` returns `source()`,
  instead of forwarding to the wrapped error.
- **`Policy::on_task_finished` is called only for tasks that were started.** Tasks that fail because
  a dependency failed no longer reach it, so a policy that counts running tasks keeps its limits.
- **Tasks that become ready together run in the order they were added.** `PolicyExecutor::fifo` ran
  the dependants of a finished task in reverse, and `PolicyExecutor::priority` did the same with tasks
  of equal priority.
- **Large schedules run faster.** The time spent on scheduling with a priority policy, on finished
  tasks and on failed dependants no longer grows with the square of the number of tasks.
