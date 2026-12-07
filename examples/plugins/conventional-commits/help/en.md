# conventional-commits

Helps you write messages in the `type(scope)!: description` format (for
example `fix(api): do not retry with an expired token`).

- **Suggest the message**: in the palette, "Commit message: Conventional
  message". It looks at the staged files to pick the type (`docs`, `test`,
  `ci`, `build` or `feat`) and the common folder as the scope. If the box
  already has text, it becomes the description.
- **Check before committing**: depending on the setting, it warns or cancels
  the commit when the message does not follow the format. Merges, reverts
  and `fixup!` commits pass.
- **"Type" column** in the graph, with `!` for breaking changes.
- **Write a conventional commit** (palette): a form, part by part.
- **Explain the commit message** (context menu of a graph commit).

## Settings

- **When a message does not follow the format**: `warn`, `block` or `off`.
- **Accepted types**: comma separated list.

It only asks for permission to read the repository.
