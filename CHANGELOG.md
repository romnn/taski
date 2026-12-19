# Changelog

## Unreleased

- **`Error` forwards only `Display` and `source()`.** It derives its implementation now, so the
  deprecated `Error::description` returns the standard text and `Error::cause` returns `source()`,
  instead of forwarding to the wrapped error.
