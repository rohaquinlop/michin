Add a `done N` command to `todo.sh`. It marks item N (1-based, as numbered by `list`) as done by prefixing its text with `[x] `. After `add a`, `add b`, `done 2`, the command `list` must print:

```
1. a
2. [x] b
```

`done` with a number that does not exist must exit non-zero and leave the file unchanged.
