interface Converter {
  default: (options: { module_or_path: URL }) => Promise<unknown>;
  editor_cook_web_texture: (path: string, settings: string, bytes: Uint8Array) => Uint8Array;
}

let converter: Promise<Converter> | null = null;

self.onmessage = async ({ data }: MessageEvent<{
  url: string; path: string; settings: string; bytes: Uint8Array;
}>) => {
  try {
    converter ??= (async () => {
      const mod = await import(/* @vite-ignore */ data.url) as Converter;
      await mod.default({ module_or_path: new URL("./editor-runtime_bg.wasm", data.url) });
      return mod;
    })();
    const mod = await converter;
    const result = mod.editor_cook_web_texture(data.path, data.settings, data.bytes);
    self.postMessage({ result }, { transfer: [result.buffer] });
  } catch (error) {
    self.postMessage({ error: String(error) });
  }
};

export {};
