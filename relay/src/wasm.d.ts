/**
 * A `.wasm` import, as the Workers bundler hands it over: a compiled module, ready to instantiate.
 *
 * The declaration exists so the typechecker accepts the import in `worker.ts`. The file itself is
 * built by `npm run build:wasm`, not committed, and only the bundler reads it.
 */
declare module '*.wasm' {
  const module: WebAssembly.Module;
  export default module;
}
