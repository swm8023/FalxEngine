import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const here = dirname(fileURLToPath(import.meta.url));
const uiSrc = resolve(here, "..");
const repoRoot = resolve(uiSrc, "../../../..");

const mockupTokensPath = resolve(repoRoot, "docs/design/ui-mockup/styles/tokens.css");
const productTokensPath = resolve(uiSrc, "styles/tokens.css");
const productComponentsCssPath = resolve(uiSrc, "styles/components.css");
const productWorkbenchCssPath = resolve(uiSrc, "styles/workbench.css");
const mockupIconsPath = resolve(repoRoot, "docs/design/ui-mockup/scripts/icons.js");
const productIconsPath = resolve(uiSrc, "components/Icon.tsx");
const nativeStartHtmlPath = resolve(repoRoot, "engine/launchers/editor-win/start.html");

function extractRootTokens(cssSource) {
  const withoutComments = cssSource.replace(/\/\*[\s\S]*?\*\//g, "");
  const rootMatch = withoutComments.match(/:root\s*\{([\s\S]*?)\}/);
  assert.ok(rootMatch, "Expected a :root { ... } block in CSS source");
  const body = rootMatch[1];
  const tokens = new Map();
  const declRe = /(--[a-z0-9-]+)\s*:\s*([^;]+);/gi;
  let m;
  while ((m = declRe.exec(body)) !== null) {
    const key = m[1].trim();
    const val = m[2].trim().replace(/\s+/g, " ");
    assert.equal(tokens.has(key), false, `Duplicate CSS token detected: ${key}`);
    tokens.set(key, val);
  }
  return tokens;
}

function extractMockupIconKeys(jsSource) {
  const match = jsSource.match(/const\s+PATHS\s*=\s*\{([\s\S]*?)\n\s*\};/);
  assert.ok(match, "Expected const PATHS = { ... }; in docs/design/ui-mockup/scripts/icons.js");
  const keys = [];
  for (const line of match[1].split(/\r?\n/)) {
    const m = line.match(/^\s*([A-Za-z0-9_]+)\s*:/);
    if (m) keys.push(m[1]);
  }
  return keys;
}

function extractProductIconKeys(tsxSource) {
  const match = tsxSource.match(/export\s+const\s+ICON_NODES\s*=\s*\{([\s\S]*?)\n\}\s*as\s+const;/);
  assert.ok(match, "Expected export const ICON_NODES = { ... } as const; in Icon.tsx");
  const keys = [];
  for (const line of match[1].split(/\r?\n/)) {
    const m = line.match(/^  ([A-Za-z0-9_]+)\s*:/);
    if (m) keys.push(m[1]);
  }
  return keys;
}

function walkFiles(dir, extRe, out = []) {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    const st = statSync(full);
    if (st.isDirectory()) walkFiles(full, extRe, out);
    else if (extRe.test(entry)) out.push(full);
  }
  return out;
}

test("product tokens.css mirrors all 120 authoritative Design Tokens from ui-mockup", () => {
  const mockupCss = readFileSync(mockupTokensPath, "utf8");
  const productCss = readFileSync(productTokensPath, "utf8");

  const mockupTokens = extractRootTokens(mockupCss);
  const productTokens = extractRootTokens(productCss);

  assert.equal(mockupTokens.size, 120, `Expected 120 mockup tokens, found ${mockupTokens.size}`);
  assert.equal(productTokens.size, mockupTokens.size, "Token count mismatch between mockup and product tokens.css");

  const missing = [];
  const mismatched = [];
  for (const [key, expectedVal] of mockupTokens.entries()) {
    if (!productTokens.has(key)) {
      missing.push(key);
    } else if (productTokens.get(key) !== expectedVal) {
      mismatched.push(`${key}: product=${productTokens.get(key)} vs mockup=${expectedVal}`);
    }
  }
  const extra = [...productTokens.keys()].filter((k) => !mockupTokens.has(k));

  assert.deepEqual(missing, [], `Missing tokens in product tokens.css: ${missing.join(", ")}`);
  assert.deepEqual(extra, [], `Unexpected extra tokens in product tokens.css: ${extra.join(", ")}`);
  assert.deepEqual(mismatched, [], `Token value mismatches:\n${mismatched.join("\n")}`);

  assert.match(productCss, /color-scheme\s*:\s*dark\s*;/, "Product tokens.css must declare color-scheme: dark");
  assert.match(productCss, /:focus-visible\s*\{[\s\S]*?var\(--focus-ring\)/, "Product tokens.css must declare unified :focus-visible ring");
});

test("product Icon.tsx mirrors all 74 unified SVG icon keys from ui-mockup with safe fallback", () => {
  const mockupJs = readFileSync(mockupIconsPath, "utf8");
  const productTsx = readFileSync(productIconsPath, "utf8");
  const componentsCss = readFileSync(productComponentsCssPath, "utf8");

  const mockupKeys = extractMockupIconKeys(mockupJs);
  const productKeys = extractProductIconKeys(productTsx);

  assert.equal(mockupKeys.length, 74, `Expected 74 mockup icon keys, found ${mockupKeys.length}`);
  assert.equal(new Set(mockupKeys).size, 74, "Duplicate icon keys in mockup icons.js");
  assert.equal(new Set(productKeys).size, productKeys.length, "Duplicate icon keys in product Icon.tsx");

  const mockupSet = new Set(mockupKeys);
  const productSet = new Set(productKeys);
  const missing = mockupKeys.filter((k) => !productSet.has(k));
  const extra = productKeys.filter((k) => !mockupSet.has(k));

  assert.deepEqual(missing, [], `Missing icon keys in Icon.tsx: ${missing.join(", ")}`);
  assert.deepEqual(extra, [], `Unexpected extra icon keys in Icon.tsx: ${extra.join(", ")}`);
  assert.ok(productSet.has("fallback"), "Icon.tsx must define a 'fallback' icon");
  assert.match(productTsx, /ICON_NODES\.fallback/, "Icon.tsx must fall back to ICON_NODES.fallback for unknown names");
  assert.match(componentsCss, /\.svg-icon\s*\{[\s\S]*?stroke-width\s*:\s*1\.5\s*;/, ".svg-icon must use stroke-width: 1.5");
});

test("zero native browser blocking dialogs (window.confirm / window.prompt / window.alert) remain in UI source", () => {
  const violations = [];
  const pattern = /\b(?:window|globalThis|self)\s*\.\s*(?:confirm|prompt|alert)\s*\(/g;
  for (const file of walkFiles(uiSrc, /\.(ts|tsx)$/)) {
    const content = readFileSync(file, "utf8");
    const matches = content.match(pattern);
    if (matches) {
      violations.push(`${relative(repoRoot, file)}: ${matches.join(", ")}`);
    }
  }
  assert.deepEqual(violations, [], `Native browser dialogs found:\n${violations.join("\n")}`);
});

test("removed legacy dead files do not reappear", () => {
  assert.equal(existsSync(resolve(uiSrc, "components/ScrubberInput.tsx")), false, "ScrubberInput.tsx must remain removed");
  assert.equal(existsSync(resolve(uiSrc, "dialogs/ProjectDialogs.tsx")), false, "ProjectDialogs.tsx must remain removed");
});

test("all product CSS stylesheets obey Design System Hard Bans (0 bare colors, 0 <10px fonts, 0 undefined vars, 0 out-of-band z-index)", () => {
  const rootTokens = extractRootTokens(readFileSync(productTokensPath, "utf8"));
  const cssFiles = walkFiles(uiSrc, /\.css$/).filter((f) => resolve(f) !== resolve(productTokensPath));
  assert.ok(cssFiles.length >= 10, `Expected >= 10 product CSS files, found ${cssFiles.length}`);

  // Dynamic inline CSS custom properties set from TSX components at runtime.
  const runtimeDynamicVars = new Set([
    "--thumb-size",
    "--kind-color",
    "--vp-aspect",
    "--apg-text",
  ]);

  // Collect all locally declared custom properties across stylesheets.
  const declaredVars = new Set([...rootTokens.keys(), ...runtimeDynamicVars]);
  for (const file of cssFiles) {
    const stripped = readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    const declRe = /(--[a-z0-9-]+)\s*:/gi;
    let m;
    while ((m = declRe.exec(stripped)) !== null) {
      declaredVars.add(m[1]);
    }
  }

  const undefinedVarViolations = [];
  const sub10pxViolations = [];
  const zIndexViolations = [];
  const bareColorViolations = [];
  let exemptionCount = 0;

  for (const file of cssFiles) {
    const rel = relative(repoRoot, file).replace(/\\/g, "/");
    const raw = readFileSync(file, "utf8");
    const lines = raw.split(/\r?\n/);

    let inBlockComment = false;
    let prevWasExemption = false;

    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      const lineNo = i + 1;

      const hasExemption = line.includes("Hard-Ban Exemption:");
      // Strip inline /* ... */ comments while tracking multi-line comments.
      let code = "";
      let j = 0;
      while (j < line.length) {
        if (inBlockComment) {
          const end = line.indexOf("*/", j);
          if (end === -1) {
            j = line.length;
          } else {
            inBlockComment = false;
            j = end + 2;
          }
        } else {
          const start = line.indexOf("/*", j);
          if (start === -1) {
            code += line.slice(j);
            j = line.length;
          } else {
            code += line.slice(j, start);
            inBlockComment = true;
            j = start + 2;
          }
        }
      }

      if (!code.trim()) {
        if (hasExemption) prevWasExemption = true;
        continue;
      }

      // 1. Check undefined CSS variables (including banned var(--border) / var(--warning)).
      const varRe = /var\(\s*(--[a-z0-9-]+)/gi;
      let vm;
      while ((vm = varRe.exec(code)) !== null) {
        const varName = vm[1];
        if (!declaredVars.has(varName)) {
          undefinedVarViolations.push(`${rel}:${lineNo}: undefined var(${varName})`);
        }
      }

      // 2. Check sub-10px font-size literals (0px allowed for icon-only hide rules).
      const fontRe = /font-size\s*:\s*([0-9]+(?:\.[0-9]+)?)px/gi;
      let fm;
      while ((fm = fontRe.exec(code)) !== null) {
        const px = Number(fm[1]);
        if (px > 0 && px < 10) {
          sub10pxViolations.push(`${rel}:${lineNo}: font-size: ${px}px (< 10px)`);
        }
      }

      // 3. Check out-of-band bare numeric z-index (> 20 must use --z-* tokens).
      const zRe = /z-index\s*:\s*([0-9]+)\b/gi;
      let zm;
      while ((zm = zRe.exec(code)) !== null) {
        const z = Number(zm[1]);
        if (z > 20) {
          zIndexViolations.push(`${rel}:${lineNo}: bare z-index: ${z} (must use --z-* token)`);
        }
      }

      // 4. Check bare Hex / rgb() / rgba() literals (strip CSS #id selectors before checking hex colors).
      const colonIdx = code.indexOf(":");
      const valuePart = colonIdx >= 0 ? code.slice(colonIdx + 1) : code;
      const colorRe = /#[0-9a-fA-F]{3,8}\b|\brgba?\s*\(/g;
      const colorHits = valuePart.match(colorRe);
      if (colorHits) {
        if (hasExemption || prevWasExemption) {
          exemptionCount++;
        } else {
          bareColorViolations.push(`${rel}:${lineNo}: ${colorHits.join(", ")} -> ${code.trim()}`);
        }
      }

      prevWasExemption = hasExemption;
    }
  }

  assert.deepEqual(undefinedVarViolations, [], `Undefined CSS variables:\n${undefinedVarViolations.join("\n")}`);
  assert.deepEqual(sub10pxViolations, [], `Sub-10px font sizes:\n${sub10pxViolations.join("\n")}`);
  assert.deepEqual(zIndexViolations, [], `Out-of-band bare z-index:\n${zIndexViolations.join("\n")}`);
  assert.deepEqual(bareColorViolations, [], `Unauthorized bare color literals:\n${bareColorViolations.join("\n")}`);
  assert.ok(exemptionCount <= 1, `Expected at most 1 documented color exemption (HSV hue bar), found ${exemptionCount}`);
});

test("Windows native startup page start.html mirrors authoritative Design Tokens and native contracts", () => {
  const productTokens = extractRootTokens(readFileSync(productTokensPath, "utf8"));
  const startHtml = readFileSync(nativeStartHtmlPath, "utf8");
  const styleMatch = startHtml.match(/<style>([\s\S]*?)<\/style>/);
  assert.ok(styleMatch, "Expected <style> block in engine/launchers/editor-win/start.html");
  const startTokens = extractRootTokens(styleMatch[1]);

  const requiredKeys = [
    "--surface-0",
    "--surface-1",
    "--surface-2",
    "--surface-3",
    "--surface-4",
    "--border-subtle",
    "--border-default",
    "--border-strong",
    "--text-primary",
    "--text-secondary",
    "--text-muted",
    "--text-on-accent",
    "--accent",
    "--accent-hover",
    "--accent-active",
    "--danger",
    "--danger-text",
    "--ok",
    "--ok-text",
  ];

  const mismatches = [];
  for (const key of requiredKeys) {
    const expected = productTokens.get(key);
    const actual = startTokens.get(key);
    if (actual !== expected) {
      mismatches.push(`${key}: start.html=${actual} vs tokens.css=${expected}`);
    }
  }
  assert.deepEqual(mismatches, [], `start.html token mismatches:\n${mismatches.join("\n")}`);

  // Verify native frameless drag regions & E2E DOM hooks remain intact.
  assert.match(startHtml, /<html\s+lang="zh-CN">/i, "start.html must declare lang=\"zh-CN\"");
  assert.match(
    startHtml,
    /http-equiv="Content-Security-Policy"/i,
    "start.html must retain Content-Security-Policy meta tag",
  );
  assert.match(startHtml, /<header\b[^>]*\bhidden\b/, "start.html <header> must start hidden until host confirms windowState");
  assert.match(
    styleMatch[1],
    /header:not\(\[hidden\]\)/,
    "start.html CSS must gate header display with header:not([hidden]) so [hidden] prevents double titlebars",
  );
  assert.match(startHtml, /app-region\s*:\s*drag/, "start.html must declare app-region: drag");
  assert.match(startHtml, /app-region\s*:\s*no-drag/, "start.html must declare app-region: no-drag");
  assert.equal(startHtml.includes("4173"), false, "start.html must not reference Vite port 4173");
  assert.match(startHtml, /id="submit"[^>]*\bdisabled\b/, "start.html #submit must start disabled until host sends ready");
  for (const id of ["connect", "addr", "history", "backend", "submit", "forget", "status"]) {
    assert.ok(startHtml.includes(`id="${id}"`), `start.html missing required element id="${id}"`);
  }
  assert.ok(startHtml.includes('class="window-controls"'), "start.html missing .window-controls");
});

test("Windows native startup page start.html obeys host.rs and windows.rs IPC protocol", () => {
  const startHtml = readFileSync(nativeStartHtmlPath, "utf8");
  const scriptMatch = startHtml.match(/<script>([\s\S]*?)<\/script>/);
  assert.ok(scriptMatch, "Expected <script> block in start.html");
  const scriptSource = scriptMatch[1];

  function createStorage(initial = {}) {
    const data = new Map(Object.entries(initial));
    const api = {
      getItem: (k) => (data.has(k) ? data.get(k) : null),
      setItem: (k, v) => {
        data.set(String(k), String(v));
      },
      removeItem: (k) => {
        data.delete(String(k));
      },
      clear: () => data.clear(),
    };
    return {
      data,
      proxy: new Proxy(api, {
        ownKeys: () => [...data.keys()],
        getOwnPropertyDescriptor: (_, prop) =>
          data.has(String(prop))
            ? { enumerable: true, configurable: true, value: data.get(String(prop)) }
            : undefined,
      }),
    };
  }

  function bootPage({ storage = createStorage(), probeHandler } = {}) {
    const makeNode = (tag, props = {}) => {
      const listeners = new Map();
      const attrs = new Map(Object.entries(props.attrs || {}));
      const node = {
        tagName: tag.toUpperCase(),
        id: props.id || "",
        value: props.value ?? "",
        disabled: Boolean(props.disabled),
        hidden: Boolean(props.hidden),
        textContent: "",
        className: "",
        title: "",
        dataset: { ...(props.dataset || {}) },
        children: [],
        onclick: null,
        onsubmit: null,
        append(...items) {
          this.children.push(...items);
        },
        replaceChildren(...items) {
          this.children = items;
        },
        setAttribute(k, v) {
          attrs.set(k, String(v));
        },
        getAttribute(k) {
          return attrs.get(k) ?? null;
        },
        addEventListener(type, fn) {
          if (!listeners.has(type)) listeners.set(type, []);
          listeners.get(type).push(fn);
        },
        dispatch(type, ev = {}) {
          const event = { preventDefault() {}, target: node, ...ev };
          if (type === "click" && typeof node.onclick === "function") node.onclick(event);
          if (type === "submit" && typeof node.onsubmit === "function") node.onsubmit(event);
          for (const fn of listeners.get(type) || []) fn(event);
        },
        closest(sel) {
          if (sel === "[data-window]" && node.dataset.window) return node;
          return null;
        },
        querySelector(sel) {
          if (sel === "path") return props.path || null;
          if (sel === '[data-window="maximize"]') return buttons.maximize;
          return null;
        },
      };
      return node;
    };

    const maxPath = makeNode("path");
    const buttons = {
      minimize: makeNode("button", { dataset: { window: "minimize" } }),
      maximize: makeNode("button", { dataset: { window: "maximize" }, path: maxPath }),
      close: makeNode("button", { dataset: { window: "close" } }),
    };
    const controls = makeNode("div", { className: "window-controls" });
    const header = makeNode("header", { hidden: true });
    const elements = {
      addr: makeNode("input", { id: "addr" }),
      history: makeNode("datalist", { id: "history" }),
      backend: makeNode("select", { id: "backend", value: "dx12" }),
      status: makeNode("p", { id: "status" }),
      submit: makeNode("button", { id: "submit", disabled: true }),
      forget: makeNode("button", { id: "forget" }),
      connect: makeNode("form", { id: "connect" }),
    };

    const sent = [];
    const listeners = [];
    const hostState = { maximized: false, project: null, opened: false, closed: false, prefAck: null };
    const emit = (data) => {
      for (const fn of [...listeners]) fn({ data });
    };

    const webview = {
      addEventListener(type, fn) {
        if (type === "message") listeners.push(fn);
      },
      removeEventListener(type, fn) {
        const idx = listeners.indexOf(fn);
        if (idx >= 0) listeners.splice(idx, 1);
      },
      postMessage(msg) {
        sent.push(msg);
        if (msg.op === "caption") {
          if (msg.action === "attach") {
            emit({ op: "windowState", maximized: hostState.maximized });
          } else if (msg.action === "maximize") {
            hostState.maximized = !hostState.maximized;
            emit({ op: "windowState", maximized: hostState.maximized });
          } else if (msg.action === "close") {
            hostState.closed = true;
          }
          return;
        }
        if (msg.op === "init") {
          emit({ op: "boot" });
          return;
        }
        if (msg.op === "started") {
          emit({ op: "ready", error: "" });
          return;
        }
        if (msg.op === "preference") {
          hostState.prefAck = msg.ok;
          return;
        }
        if (msg.op === "probe") {
          const address = typeof msg.address === "string" ? msg.address : "";
          const target = typeof msg.target === "string" ? msg.target : "";
          const res = probeHandler
            ? probeHandler(address, target)
            : { ok: true, origin: "http://" + address, target, key: "aa".repeat(32) };
          if (!res.ok) {
            emit({ op: "ready", error: res.error });
          } else {
            hostState.project = { origin: res.origin, target: res.target };
            emit({ op: "proof", origin: res.origin, key: res.key });
          }
          return;
        }
        if (msg.op === "connect" && hostState.project) {
          emit({ op: "connected", origin: hostState.project.origin, target: hostState.project.target });
          return;
        }
        if (msg.op === "open") {
          hostState.opened = true;
        }
      },
    };

    const document = {
      getElementById: (id) => elements[id] || null,
      querySelector: (sel) => {
        if (sel === "header") return header;
        if (sel === ".window-controls") return controls;
        if (sel === '[data-window="maximize"]') return buttons.maximize;
        return null;
      },
      querySelectorAll: (sel) => (sel === "[data-window]" ? Object.values(buttons) : []),
      createElement: (tag) => makeNode(tag),
    };
    const sandbox = {
      URL,
      Map,
      JSON,
      Object,
      Array,
      Promise,
      Error,
      Option: function Option(text, value) {
        return { text, value: value ?? text };
      },
      localStorage: storage.proxy,
      document,
      chrome: { webview },
      window: { chrome: { webview } },
    };

    vm.runInNewContext(scriptSource, sandbox);
    return { elements, header, buttons, maxPath, sent, hostState, emit, storage };
  }

  // 1. Corrupt history fallback, frameless attach, and boot -> started -> ready handshake.
  const storage = createStorage({ recent: "{bad" });
  const failProbe = (address) =>
    address === "bad-host"
      ? { ok: false, error: "连接失败 · 请输入内部 IPv4 地址或 localhost" }
      : { ok: true, origin: "http://" + address, target: "vulkan", key: "aa".repeat(32) };
  const p1 = bootPage({ storage, probeHandler: failProbe });

  assert.equal(p1.header.hidden, false, "header must unhide after caption/attach receives windowState");
  assert.equal(p1.buttons.maximize.getAttribute("aria-label"), "最大化");
  assert.equal(p1.elements.submit.disabled, false, "#submit must enable after boot -> started -> ready");
  assert.equal(p1.elements.addr.value, "127.0.0.1:8810");
  assert.equal(p1.elements.backend.value, "dx12");
  assert.ok(p1.sent.some((m) => m.op === "caption" && m.action === "attach"));
  assert.ok(p1.sent.some((m) => m.op === "started" && m.enabled === false));

  // Maximize/restore round-trip updates button label and glyph.
  p1.buttons.maximize.dispatch("click");
  assert.equal(p1.buttons.maximize.getAttribute("aria-label"), "还原");
  p1.buttons.maximize.dispatch("click");
  assert.equal(p1.buttons.maximize.getAttribute("aria-label"), "最大化");

  // 2. Probe failure surfaces host error message and re-enables #submit.
  p1.elements.addr.value = "bad-host";
  p1.elements.connect.dispatch("submit");
  assert.match(p1.elements.status.textContent, /连接失败/);
  assert.equal(p1.elements.submit.disabled, false);

  // 3. Builder key mismatch blocks connection and preserves pinned key until #forget is clicked.
  const server = "127.0.0.1:18857";
  const pinKey = "builder:http://" + server;
  storage.data.set(pinKey, "00".repeat(32));
  p1.elements.addr.value = server;
  p1.elements.backend.value = "vulkan";
  p1.elements.connect.dispatch("submit");
  assert.match(p1.elements.status.textContent, /构建密钥已更改/);
  assert.equal(storage.data.get(pinKey), "00".repeat(32));
  assert.equal(p1.hostState.opened, false);
  assert.equal(p1.elements.submit.disabled, false);

  // 4. #forget clears builder:* keys and allows connecting with the new key.
  p1.elements.forget.dispatch("click");
  assert.equal(storage.data.has(pinKey), false);
  p1.elements.connect.dispatch("submit");
  assert.equal(storage.data.get(pinKey), "aa".repeat(32));
  assert.equal(p1.hostState.opened, true, "successful probe -> proof -> connect -> connected must send open");
  assert.deepEqual(JSON.parse(storage.data.get("recent")), [{ address: server, target: "vulkan" }]);

  // 5. RenderDoc preference & rollback handshake matches host.rs.
  p1.emit({ op: "preference", enabled: true });
  assert.equal(storage.data.get("renderdoc"), "true");
  assert.equal(p1.hostState.prefAck, true);
  p1.emit({ op: "rollback", enabled: false });
  assert.equal(storage.data.get("renderdoc"), "false");
  assert.equal(storage.data.get(pinKey), "aa".repeat(32), "rollback must not delete builder trust pins");

  // 6. Next boot restores recent server/backend and reports stored RenderDoc preference.
  storage.data.set("renderdoc", "true");
  const p2 = bootPage({ storage });
  assert.equal(p2.elements.addr.value, server);
  assert.equal(p2.elements.backend.value, "vulkan");
  assert.ok(p2.sent.some((m) => m.op === "started" && m.enabled === true));
});

test("workbench.css preserves 9/9 native-editor WebView2 transparent viewport chain", () => {
  const workbenchCss = readFileSync(productWorkbenchCssPath, "utf8");
  const blockMatch = workbenchCss.match(/html:has\(>\s*body\.native-editor\)[\s\S]*?\{[\s\S]*?background\s*:\s*transparent\s*;[\s\S]*?\}/);
  assert.ok(blockMatch, "workbench.css must declare html:has(> body.native-editor) transparent viewport rule");
  const rule = blockMatch[0];
  for (const selector of [
    "body.native-editor",
    "#root",
    ".app-shell",
    ".workbench",
    ".center-column",
    ".editor-stage-wrap",
    ".viewport-stage",
    ".viewport-wrap",
    "#viewport",
  ]) {
    assert.ok(rule.includes(selector), `native-editor transparent chain missing selector: ${selector}`);
  }
});
