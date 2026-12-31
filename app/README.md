# Lied reader app

The app a musician plays from: a Flutter project for phones and tablets. So far
it logs in, keeps the player's parts on the device and shows them.

- What it is to become, and why: [docs/app-design.md](../docs/app-design.md)
- How to work on it: *The reader app* in [CLAUDE.md](../CLAUDE.md)

```bash
just app-check    # format, analysis, tests, licences
just app-run      # on a connected device
```

The tests need `clang` on the machine: the PDF library builds a small helper with
it. Android, iOS and web builds bring their own compiler.
