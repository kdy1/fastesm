# fastesm

Simple patch, faster build. This simple tool resolves `export *` in compiled files eagerly, so that the compiled files can be loaded faster.

# Why

When you have a lot of `export *` in your compiled files, a bundler have to read all dependencies to resolve the `export *`. This is slow, so some tools implement special logic for this kinds of files. Instead, `fastesm` resolves `export *` in `node_modules` so the bundler can load the only necessary files.

## Example

- Input path: `node_modules/date-fns/index.mjs`

```js
// This file is generated automatically by `scripts/build/indices.ts`. Please, don't change it.
export * from "./add.mjs";
export * from "./addBusinessDays.mjs";
// 241 more re-exports with export *
```

A bundler cannot know which file exports `add` or `addBusinessDays` without reading all dependencies.

- Output path: **identical as the input file**.

```js
// This file is generated automatically by `scripts/build/indices.ts`. Please, don't change it.
export { add } from "./add.mjs";
export { addBusinessDays } from "./addBusinessDays.mjs";
// more named reexports
```

Now the bundler knows that it does not need to load `addBusinessDays.mjs` if only `add` is imported.

# Usage

```bash
npm i -D fastesm

# If you want to check the difference, run directly.
npx fastesm patch node_modules
```

Recommended way to use `fastesm` is invoking it in `package.json`:

```json
{
  "scripts": {
    "setup": "fastesm patch"
  }
}
```

# License

Apache-2.0
