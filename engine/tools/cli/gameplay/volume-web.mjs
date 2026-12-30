// Run by gameplay_volume_web_module_lifecycle with real Rust PIC modules.
import assert from 'node:assert/strict'
import { copyFileSync, readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { gameplayLoader } from '../../../launchers/web/host/gameplay.js'

const stage = process.argv[2]
// wasm-bindgen imports the browser host relative to runtime.js.
const browser = new URL('../../../launchers/web/host/', import.meta.url)
for (const name of readdirSync(browser)) {
    if (name.endsWith('.js')) copyFileSync(new URL(name, browser), join(stage, name))
}
const bytes = name => readFileSync(join(stage, name))
const api = await import(pathToFileURL(join(stage, 'runtime.js')))
const host = api.initSync({ module: bytes('runtime_bg.wasm') })
const install = gameplayLoader(api, host)
const abi = api.falx_gameplay_abi()
const valid = bytes('valid.wasm')
const invalid = bytes('invalid.wasm')
await install(valid, abi, 'a')
const table = host.__indirect_function_table
const first = table.length
await assert.rejects(install(invalid, abi, 'b'), /density.*mismatch/)
await assert.rejects(install(valid, abi + 1, 'a'), /ABI mismatch/)
assert.ok(table.length > first)
const previous = table.length
await install(new Uint8Array())
await install(valid, abi, 'a')
assert.equal(table.length, previous)
const stale = install(valid, abi, 'late')
await install(new Uint8Array())
await assert.rejects(stale, { name: 'AbortError' })
await install(valid, abi, 'a')
await install(new Uint8Array())
