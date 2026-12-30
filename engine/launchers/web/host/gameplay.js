// Trusted wasm32 PIC modules only. Native Rust calls share memory, stack and table.
// Keep previous table slots alive because Bevy can intern system-set vtables.
function memoryInfo(m) {
    const bytes = new Uint8Array(WebAssembly.Module.customSections(m, 'dylink.0')[0])
    let pos = 0
    const read = () => {
        let n = 0, shift = 0
        for (;;) {
            if (pos >= bytes.length || shift > 28) throw Error('malformed dylink.0')
            const b = bytes[pos++]
            n += (b & 127) * 2 ** shift
            if (b < 128) return n
            shift += 7
        }
    }
    if (read() !== 1) throw Error('missing dylink memory info')
    read()
    return { dataBytes:read(), dataAlign:2**read(), tableSlots:read(), tableAlign:2**read() }
}

export function missing(host,m) {
    const local = new Set(WebAssembly.Module.exports(m).map(i=>i.name))
    return WebAssembly.Module.imports(m).filter(({module,name}) => {
        if (module === 'env') return !['__memory_base','__table_base'].includes(name) && !(name in host)
        if (module === 'GOT.func') return !(name in host) && !local.has(name)
        if (module === 'GOT.mem') return !(name in host)
        return true
    })
}
async function link(api,host,m) {
    const miss = missing(host,m)
    if (miss.length) throw Error('unavailable exports: ' + JSON.stringify(miss.slice(0,3)))
    const info = memoryInfo(m)
    const table = host.__indirect_function_table
    const start = table.length
    const base = Math.ceil(start / info.tableAlign) * info.tableAlign
    const gotF=Object.create(null),gotM=Object.create(null)
    const cell = x=>new WebAssembly.Global({value:'i32',mutable:true},x)
    for (const {module,name} of WebAssembly.Module.imports(m)) {
        if (module==='GOT.func') gotF[name] = cell(0)
        if (module==='GOT.mem') gotM[name] = cell(host[name].value)
    }
    let next = base + info.tableSlots
    const slot = next + Object.keys(gotF).length
    // Keep old versions resident. Bevy's process-wide interners can retain callbacks.
    table.grow(slot+2-start)
    const data = api.falx_gameplay_reserve(info.dataBytes,info.dataAlign)
    if(!data)throw Error("Gameplay static data allocation failed")
    const env=Object.create(host,{__memory_base:{value:data},__table_base:{value:base}})
    const instance = await WebAssembly.instantiate(m,{env,'GOT.func':gotF,'GOT.mem':gotM})
    const game = instance.exports
    for (const [name,g] of Object.entries(gotF)) {
        table.set(next,game[name] ?? host[name])
        g.value=next++
    }
    game.__wasm_apply_data_relocs?.()
    game.__wasm_call_ctors?.()
    if (!game.falx_gameplay_factory || !game.falx_gameplay_volumes)
        throw Error('Missing gameplay factory or volume export')
    table.set(slot,game.falx_gameplay_factory)
    table.set(slot+1,game.falx_gameplay_volumes)
    return [slot, slot+1]
}

export function gameplayLoader(api, host) {
    const slots = new Map()
    let revision = 0
    return async (bytes, abi = api.falx_gameplay_abi(), key = undefined, signal = undefined) => {
        signal?.throwIfAborted()
        if (abi !== api.falx_gameplay_abi()) throw Error("Gameplay ABI mismatch")
        const request = ++revision
        const checkCurrent = () => {
            signal?.throwIfAborted()
            if (request !== revision) throw new DOMException('Gameplay module superseded', 'AbortError')
        }
        if (!bytes.byteLength || (bytes.byteLength < 32 && new TextDecoder().decode(bytes)==="FALX-NO-GAMEPLAY")) {
            api.falx_gameplay_select(0,0)
            return
        }
        if (key && slots.has(key)) {
            api.falx_gameplay_select(...slots.get(key))
            return
        }
        const m = await WebAssembly.compile(bytes)
        checkCurrent()
        const [version] = WebAssembly.Module.customSections(m,"falx.build")
        if (!version || new TextDecoder().decode(version)!==api.gameplayBuild)
            throw Error("Gameplay 和当前引擎构建不匹配，请重新加载编辑器")
        const entry=await link(api,host,m)
        checkCurrent()
        api.falx_gameplay_select(...entry)
        if (key) slots.set(key,entry)
    }
}
