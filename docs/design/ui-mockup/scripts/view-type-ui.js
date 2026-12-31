/* ==========================================================================
   View 3: All 19 Type UI Controls Matrix + Decorators + Reserved Previews
   1:1 aligned with PropertyWidgetRegistry, Rust PropertyUiMeta & Role B Audit
   ========================================================================== */
(function (global) {
  "use strict";
  const NS = (global.FalxMockup = global.FalxMockup || {});

  const BITFLAG_LAYERS = [
    { bit: 1, name: "Default",     label: "Layer 0 · Default" },
    { bit: 2, name: "Transparent", label: "Layer 1 · Transparent" },
    { bit: 4, name: "Planar",      label: "Layer 2 · Planar Reflect" },
    { bit: 8, name: "Shadow",      label: "Layer 3 · Shadow Only" },
  ];

  const st = {
    showDesc: false,
    narrowInspector: false,
    readOnly: false,
    optFloatEnabled: true,
    optIntEnabled: false,
    quatMode: "euler", // "euler" | "xyzw"
    mat4Expanded: true,
    mat4: [1, 0, 0, 2, 0, 1, 0, 1.5, 0, 0, 1, -3, 0, 0, 0, 1],
    tags: ["MainWorld", "Rain_FX", "Gameplay_Combat"],
    arrayItems: ["Slot_0_Armor", "Slot_1_Visor", "Slot_2_Trim"],
    bitmask: 5, // Layer 0 + Layer 2
    channelMask: 15, // R G B A
    enumSeg: "auto_partition",
    enumSelect: "trilinear_aniso",
    enumSelectLabel: "三线性各向异性 16x",
    assetRefUid: "tex-01",
    entityRefId: 3,
    rgbaColor: [0.23, 0.51, 0.96, 0.85],
    rgbaHex: "#3B82F6",
    hdrColor: [0.22, 0.74, 0.97],
    hdrHex: "#38BDF8",
    hdrEv: 3.2,
  };

  function formatBitflagsLabel(mask) {
    const active = BITFLAG_LAYERS.filter(function (l) { return !!(mask & l.bit); });
    if (active.length === 0) return "未选择渲染层 (0x00)";
    if (active.length === BITFLAG_LAYERS.length) return "全部 " + active.length + " 层 · All";
    return "已选 " + active.length + " 层 · " + active.map(function (l) { return l.name; }).join(", ");
  }

  function isIdentityMat4(m) {
    const id = [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1];
    return id.every(function (v, i) { return Math.abs((m[i] || 0) - v) < 1e-4; });
  }

  function renderTypeUi(root) {
    if (NS.hideTooltip) NS.hideTooltip();
    const ro = st.readOnly;
    const hostClass = st.narrowInspector ? "tu-narrow-host" : "gallery-grid-2";
    const boundAsset = st.assetRefUid ? NS.DATA.ASSETS.find(function (a) { return a.uid === st.assetRefUid; }) : null;
    const boundEnt = st.entityRefId ? NS.DATA.ENTITIES.find(function (e) { return e.id === st.entityRefId; }) : null;
    const rgbaBg = "rgba(" + Math.round(st.rgbaColor[0] * 255) + "," + Math.round(st.rgbaColor[1] * 255) + "," + Math.round(st.rgbaColor[2] * 255) + "," + st.rgbaColor[3].toFixed(2) + ")";

    root.innerHTML =
      '<div class="gallery-page">' +
        '<div class="gallery-hero">' +
          '<div>' +
            '<h1>全量反射类型控件矩阵（19 类 Type UI + 属性装饰层）</h1>' +
            '<p>覆盖 <code>PropertyWidgetRegistry</code> 现有全部控件，并补齐岗位 B 审计的 <code>Option&lt;T&gt;</code>、<code>array/Vec&lt;T&gt;</code>、<code>struct/AABB/Sphere</code>、<code>quat</code>、<code>mat4</code> 与 <code>ColorInput</code> R/G/B 轴标修正。所有数值手柄支持拖拽 + Shift 0.1× / Alt 10× / Esc 取消。</p>' +
          "</div>" +
          '<div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;">' +
            '<button type="button" class="btn' + (st.showDesc ? " active" : "") + '" id="tu-toggle-desc">' + NS.icon("info", "sm") + "全局显示说明</button>" +
            '<button type="button" class="btn' + (st.narrowInspector ? " active" : "") + '" id="tu-toggle-narrow">' + NS.icon("layout", "sm") + "窄栏断点 (268px)</button>" +
            '<button type="button" class="btn' + (st.readOnly ? " active" : "") + '" id="tu-toggle-ro">' + NS.icon("lock", "sm") + "只读锁态</button>" +
          "</div>" +
        "</div>" +

        '<div id="tu-controls-host" class="' + hostClass + '">' +
          /* Column A: Types 1-9 + Decorators & Reserved Previews (Balanced height with Column B) */
          '<div style="display:flex;flex-direction:column;gap:12px;min-width:0;">' +
            '<div class="comp-card">' +
              '<div class="comp-card-head"><span class="comp-card-icon">' + NS.icon("sliders", "sm", "color:var(--accent-text)") + '</span><span class="comp-card-title">基础标量与文本<span class="comp-card-sub">（01 – 06）</span></span><span class="comp-card-spacer"></span><span class="fx-badge accent">可交互</span></div>' +
              '<div class="comp-card-body">' +
                rowHtml("01 · 无界浮点", "intensity: f32", "水平拖拽 ↔ 手柄，Shift 0.1× 精细，Alt 10× 快速，Esc 回滚。",
                  '<div class="drag-num" data-step="0.1"><span class="drag-num-handle">↔</span><input type="number" value="3.20"><span class="drag-num-unit">lm</span></div>', { overridden: true, stack: "xs" }) +
                rowHtml("02a · 线性滑块", "roughness: f32", "UE 风格轨道填充 + 右侧精确数值双向联动；窄轨自动隐藏起止浮字。",
                  '<div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:42%;"></div><div class="prop-slider-overlay"><span>0.0</span><span>1.0</span></div></div><div class="drag-num"><input type="number" value="0.42"></div></div>', { stack: "narrow" }) +
                rowHtml("02b · 对数滑块", "far_clip: f32", "对数刻度适合跨数量级参数（如相机远裁剪面 1 ~ 10000 m）。",
                  '<div class="prop-slider" data-min="1" data-max="10000" data-log="true"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:67.5%;"></div><div class="prop-slider-overlay"><span class="prop-slider-log-tag">LOG</span><span>10000 m</span></div></div><div class="drag-num"><input type="number" value="500.00"></div></div>', { stack: "narrow" }) +
                rowHtml("03 · 角度 (Angle)", "fov_y: rad→deg", "底层存储弧度，UI 始终以角度 (°) 展示与编辑，修复 MapInspector 单位不一致。",
                  '<div class="prop-slider" data-min="15" data-max="120"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:42.8%;"></div><div class="prop-slider-overlay"><span>15°</span><span>120°</span></div></div><div class="drag-num"><input type="number" value="60.0"><span class="drag-num-unit">°</span></div></div>', { stack: "narrow" }) +
                rowHtml("04 · 整型 (Int/Uint)", "shadow_res: u32", "强制整数步进，带紧凑 − / + 微调按钮与键盘 ↑/↓ 支持。",
                  '<div class="drag-num" data-int="true" data-step="1" data-min="1" data-max="8"><span class="drag-num-handle">#</span><input type="number" value="4"><span class="drag-num-unit">层</span><div class="drag-num-steppers"><button type="button" class="drag-num-step-btn" data-dir="down">' + NS.icon("minus", "sm") + '</button><button type="button" class="drag-num-step-btn" data-dir="up">' + NS.icon("plus", "sm") + "</button></div></div>", { stack: "xs" }) +
                rowHtml("05 · 布尔 (Bool)", "cast_shadow: bool", "统一 28×16px ToggleSwitch，全站唯一规范。",
                  '<label class="prop-toggle"><input type="checkbox" checked><span>启用实时阴影</span></label>') +
                rowHtml("06a · 单行/校验文本", "socket_name: String", "支持实时校验错误态（.is-invalid）与下方错误诊断提示。",
                  '<div><input class="fx-input is-invalid" style="width:100%;" value="RightHand*Bad"><div class="fx-field-error">标识符仅允许字母、数字与下划线</div></div>', { stack: "xs" }) +
                rowHtml("06b · 多行文本", "notes: multiline", "适合脚本说明或 JSON 载荷编辑。",
                  '<textarea class="fx-textarea" style="width:100%;">{"event":"footstep","surface":"wet_asphalt"}</textarea>', { stack: "xs" }) +
              "</div>" +
            "</div>" +

            '<div class="comp-card">' +
              '<div class="comp-card-head"><span class="comp-card-icon">' + NS.icon("move", "sm", "color:var(--kind-mesh)") + '</span><span class="comp-card-title">向量、多通道与颜色<span class="comp-card-sub">（07 – 09）</span></span><span class="comp-card-spacer"></span><span class="fx-badge ok">RGB 轴标</span></div>' +
              '<div class="comp-card-body">' +
                rowHtml("07a · Vec2", "tiling: [f32;2]", "两列 X/Y 轴色标拖拽框。",
                  '<div class="prop-vec-grid cols-2"><div class="drag-num"><span class="drag-num-handle axis-x">X</span><input type="number" value="2.00"></div><div class="drag-num"><span class="drag-num-handle axis-y">Y</span><input type="number" value="2.00"></div></div>', { stack: "narrow" }) +
                rowHtml("07b · Vec3 + 锁", "scale: [f32;3]", "三列 X/Y/Z 轴色标 + 等比缩放锁；窄栏锁钮上提标签行右侧，三轴 100% 占满下宽。",
                  '<div class="prop-vec-grid cols-3"><div class="drag-num"><span class="drag-num-handle axis-x">X</span><input type="number" value="1.00"></div><div class="drag-num"><span class="drag-num-handle axis-y">Y</span><input type="number" value="1.00"></div><div class="drag-num"><span class="drag-num-handle axis-z">Z</span><input type="number" value="1.00"></div></div>', { stack: "vec3", tail: '<button type="button" class="btn ghost micro active" data-tip="等比锁已开启">' + NS.icon("link", "sm") + "</button>" }) +
                rowHtml("07c · Vec4", "clip_plane: [f32;4]", "2×2 网格排布，含 W 紫色标轴。",
                  '<div class="prop-vec-grid cols-4"><div class="drag-num"><span class="drag-num-handle axis-x">X</span><input type="number" value="0.00"></div><div class="drag-num"><span class="drag-num-handle axis-y">Y</span><input type="number" value="1.00"></div><div class="drag-num"><span class="drag-num-handle axis-z">Z</span><input type="number" value="0.00"></div><div class="drag-num"><span class="drag-num-handle axis-w">W</span><input type="number" value="-0.50"></div></div>', { stack: "narrow" }) +
                rowHtml("08 · MixVec", "pbr_pack: mix_vec", "单行拆分为语义具名多通道，支持独立上下界滑块。",
                  '<div class="mix-vec-stack">' +
                    '<div class="prop-row stack-narrow"><span class="prop-label-text">金属度</span><div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:80%;"></div><div class="prop-slider-overlay"><span>0</span><span>1</span></div></div><div class="drag-num"><input type="number" value="0.80"></div></div></div>' +
                    '<div class="prop-row stack-narrow"><span class="prop-label-text">清漆强度</span><div class="prop-slider" data-min="0" data-max="1"><div class="prop-slider-track-wrap"><div class="prop-slider-fill" style="width:35%;"></div><div class="prop-slider-overlay"><span>0</span><span>1</span></div></div><div class="drag-num"><input type="number" value="0.35"></div></div></div>' +
                  "</div>", { fullWidth: true }) +
                rowHtml("09a · Color RGBA", "base_color: color", "点击打开暗色拾色弹层——轴标严格显示 R / G / B / A，支持 HEX 实时编辑与 0-1 / 0-255 切换。",
                  '<button type="button" class="color-trigger" id="tu-color-rgba"><span class="color-swatch-box"><span class="color-swatch-fill" style="background:' + rgbaBg + ';"></span></span><span class="color-swatch-text">' + st.rgbaHex + " · " + Math.round(st.rgbaColor[3] * 100) + '%</span><span class="fx-badge info">sRGB</span></button>', { overridden: true, stack: "narrow" }) +
                rowHtml("09b · Color HDR", "emissive: color_hdr", "支持统一 .prop-slider HDR 曝光倍率（EV）调节与 Linear 色彩空间标识。",
                  '<button type="button" class="color-trigger" id="tu-color-hdr"><span class="color-swatch-box"><span class="color-swatch-fill" style="background:' + st.hdrHex + ';"></span></span><span class="color-swatch-text">' + st.hdrHex + " · " + st.hdrEv.toFixed(1) + 'x</span><span class="fx-badge warn">HDR</span></button>', { stack: "narrow" }) +
              "</div>" +
            "</div>" +

            /* Decorators & Reserved Min-Max / Curve Previews (Moved to Column A to balance left/right height) */
            '<div class="comp-card">' +
              '<div class="comp-card-head"><span class="comp-card-icon">' + NS.icon("sparkles", "sm", "color:var(--warn)") + '</span><span class="comp-card-title">属性装饰层 & 预留<span class="comp-card-sub">（Min-Max / Curve）</span></span></div>' +
              '<div class="comp-card-body">' +
                '<div class="prop-row-wrap overridden"><div class="prop-row stack-xs has-tail"><div class="prop-label-cell"><label class="fx-checkbox"><input type="checkbox" checked></label><span class="prop-label-text">继承覆写 + 必填</span><span class="prop-req-star">*</span></div><div class="prop-control-main"><div class="drag-num"><span class="drag-num-handle">↔</span><input type="number" value="1.50"></div></div><div class="prop-row-tail"><button type="button" class="prop-reset-btn" data-tip="重置为母材质默认值">' + NS.icon("reset", "sm") + "</button></div></div>" +
                '<div class="fx-banner warn">' + NS.icon("warning", "sm") + '<span class="fx-banner-body">诊断条：当前法线贴图被标记为 sRGB，建议一键修复为 Linear。</span><button type="button" class="btn sm" id="tu-fix-diag">一键修复</button></div></div>' +
                '<div class="prop-row-wrap inactive"><div class="prop-row stack-xs"><div class="prop-label-cell"><span class="prop-lock-icon">' + NS.icon("lock", "sm") + '</span><span class="prop-label-text">静态锁定字段</span></div><div class="prop-control-main"><div class="drag-num disabled"><input type="number" value="0.00" disabled></div></div></div></div>' +
                rowHtml("预留 · Min-Max", "fade_range", "双滑块区间预览卡（供后续颗粒/淡入淡出距离扩展）。",
                  '<div class="minmax-track"><div class="minmax-rail"><div class="minmax-bar" style="left:22%;right:28%;"></div><span class="minmax-handle" style="left:22%;"></span><span class="minmax-handle" style="left:72%;"></span></div></div>', { stack: "narrow" }) +
                rowHtml("预留 · Curve 曲线", "falloff_curve", "关键帧曲线预览卡，点击可唤起曲线编辑器。",
                  '<div class="curve-preview-box"><svg width="100%" height="100%" viewBox="0 0 220 48" preserveAspectRatio="none"><path d="M0 42 C 55 42, 85 8, 220 6" fill="none" stroke="var(--accent)" stroke-width="2"/><circle cx="0" cy="42" r="3" fill="var(--text-primary)"/><circle cx="95" cy="18" r="3.5" fill="var(--accent-hover)"/><circle cx="220" cy="6" r="3" fill="var(--text-primary)"/></svg></div>', { stack: "narrow" }) +
              "</div>" +
            "</div>" +
          "</div>" +

          /* Column B: Types 10-19 */
          '<div style="display:flex;flex-direction:column;gap:12px;min-width:0;">' +
            '<div class="comp-card">' +
              '<div class="comp-card-head"><span class="comp-card-icon">' + NS.icon("layers", "sm", "color:var(--kind-material)") + '</span><span class="comp-card-title">枚举、位掩码与引用<span class="comp-card-sub">（10 – 14）</span></span></div>' +
              '<div class="comp-card-body">' +
                rowHtml("10a · Segmented", "cell_box.mode", "展示中文可读标签，不再裸露截断的 snake_case（auto_partition）。",
                  '<div class="prop-segmented">' +
                    [["persistent", "常驻域"], ["auto_partition", "自动分桶"], ["manual", "手动盒"]].map(function (c) {
                      return '<button type="button" class="prop-seg-btn' + (st.enumSeg === c[0] ? " active" : "") + '" data-seg="' + c[0] + '">' + c[1] + "</button>";
                    }).join("") +
                  "</div>", { stack: "xs" }) +
                rowHtml("10b · Select 枚举", "sampler_filter", "超 4 项枚举走自定义暗色可搜索下拉选择器，支持 ↑/↓/Enter 键盘选择。",
                  '<button type="button" class="prop-select-trigger" id="tu-enum-select"><span class="prop-select-trigger-label">' + NS.escHtml(st.enumSelectLabel) + "</span>" + NS.icon("chevronDown", "sm") + "</button>", { stack: "xs" }) +
                rowHtml("11 · Bitflags", "render_layer_mask", "32 层位掩码持久多选弹层（含全选/清空），切换实时更新摘要。",
                  '<button type="button" class="prop-select-trigger" id="tu-bitflags-btn"><span class="prop-select-trigger-label">' + NS.escHtml(formatBitflagsLabel(st.bitmask)) + "</span>" + NS.icon("chevronDown", "sm") + "</button>", { stack: "narrow" }) +
                rowHtml("12 · ChannelMask", "write_channels", "紧凑单行 R/G/B/A 通道位翻转胶囊。",
                  '<div class="prop-bit-pills">' +
                    ["R", "G", "B", "A"].map(function (ch, idx) {
                      const on = !!(st.channelMask & (1 << idx));
                      return '<button type="button" class="prop-bit-pill' + (on ? " active" : "") + '" data-chbit="' + idx + '">' + ch + "</button>";
                    }).join("") +
                  "</div>", { stack: "xs" }) +
                rowHtml("13a · AssetRef (已绑)", "albedo_tex: asset:Texture", "缩略图 + 短名 + 路径 + 搜索/定位/打开/清空 + 拖放校验。",
                  '<div class="asset-ref-slot"><div class="asset-ref-thumb" style="' + (boundAsset ? "background:linear-gradient(135deg,#2e3b52,#56729c);" : "") + '">' + (!boundAsset ? NS.icon("image", "sm", "color:var(--text-muted)") : "") + '<span class="asset-ref-thumb-bar" style="background:var(--kind-texture);"></span></div>' +
                    '<div class="asset-ref-info" id="tu-asset-info"><span class="asset-ref-name' + (!boundAsset ? " empty" : "") + '">' + NS.escHtml(boundAsset ? boundAsset.name : "未绑定贴图 (点击选择)") + '</span><span class="asset-ref-sub">' + NS.escHtml(boundAsset ? boundAsset.meta : "拖入 Texture 资产或点击搜索") + '</span></div>' +
                    '<div class="asset-ref-actions"><button type="button" class="btn ghost sm icon-only" data-tip="搜索选择资产" id="tu-asset-pick">' + NS.icon("search", "sm") + '</button><button type="button" class="btn ghost sm icon-only" data-tip="在资源浏览器定位" id="tu-asset-locate">' + NS.icon("locate", "sm") + '</button><button type="button" class="btn ghost sm icon-only" data-tip="清空绑定" id="tu-asset-clear">' + NS.icon("close", "sm") + "</button></div></div>", { stack: "narrow" }) +
                rowHtml("13b · AssetRef (断链)", "ibl: asset:Ibl", "源文件丢失或 UID 失效时高亮警告态。",
                  '<div class="asset-ref-slot broken"><div class="asset-ref-thumb">' + NS.icon("warning", "sm", "color:var(--warn)") + '</div><div class="asset-ref-info"><span class="asset-ref-name" style="color:var(--warn-text);">引用失效 (UID 8f2a…91c)</span><span class="asset-ref-sub">原资产已被删除，请重新绑定</span></div><div class="asset-ref-actions"><button type="button" class="btn ghost sm icon-only" data-tip="清除断链" id="tu-broken-clear">' + NS.icon("close", "sm") + "</button></div></div>", { stack: "narrow" }) +
                rowHtml("14 · EntityRef", "target: component(Light)", "按组件类型约束过滤实体，支持弹窗搜索选取、一键跳转选中与清除。",
                  '<div class="asset-ref-slot"><div class="asset-ref-thumb">' + NS.icon(boundEnt ? boundEnt.icon : "light", "sm", "color:" + (boundEnt ? boundEnt.color : "var(--text-muted)")) + '</div>' +
                    '<div class="asset-ref-info" id="tu-ent-info" role="button" tabindex="0"><span class="asset-ref-name' + (!boundEnt ? " empty" : "") + '">' + NS.escHtml(boundEnt ? boundEnt.name + " (#" + boundEnt.id + ")" : "未绑定实体 (点击选择)") + '</span><span class="asset-ref-sub">' + (boundEnt ? "要求组件：falx.light · 已匹配" : "点击从场景树筛选目标实体") + '</span></div>' +
                    '<div class="asset-ref-actions"><button type="button" class="btn ghost sm icon-only" data-tip="搜索选择实体" id="tu-ent-pick">' + NS.icon("search", "sm") + '</button><button type="button" class="btn ghost sm icon-only" data-tip="选中目标实体" id="tu-ent-locate" ' + (!boundEnt ? "disabled" : "") + ">" + NS.icon("locate", "sm") + '</button><button type="button" class="btn ghost sm icon-only" data-tip="清除实体引用" id="tu-ent-clear" ' + (!boundEnt ? "disabled" : "") + ">" + NS.icon("close", "sm") + "</button></div></div>", { stack: "narrow" }) +
              "</div>" +
            "</div>" +

            '<div class="comp-card">' +
              '<div class="comp-card-head"><span class="comp-card-icon">' + NS.icon("box", "sm", "color:var(--kind-cell)") + '</span><span class="comp-card-title">新增补齐类型<span class="comp-card-sub">（15 – 19）</span></span><span class="comp-card-spacer"></span><span class="fx-badge ok">消除退化</span></div>' +
              '<div class="comp-card-body">' +
                rowHtml("15a · Option&lt;f32&gt;", "lod_range: Option<f32>", "左侧勾选启用 Some / None，不再退化为文本框！",
                  '<div class="opt-field"><label class="fx-checkbox"><input type="checkbox" id="tu-opt-f32" ' + (st.optFloatEnabled ? "checked" : "") + '></label><div class="opt-field-inner">' +
                    (st.optFloatEnabled ? '<div class="drag-num" data-step="1"><span class="drag-num-handle">↔</span><input type="number" value="128.00"><span class="drag-num-unit">m</span></div>' : '<div class="opt-field-empty">None · 使用引擎自动距离</div>') +
                  "</div></div>", { stack: "xs" }) +
                rowHtml("15b · Option&lt;u32&gt;", "parent_group: Option<u32>", "关闭状态展示清晰占位，防止非法提交字符串。",
                  '<div class="opt-field"><label class="fx-checkbox"><input type="checkbox" id="tu-opt-u32" ' + (st.optIntEnabled ? "checked" : "") + '></label><div class="opt-field-inner">' +
                    (st.optIntEnabled ? '<div class="drag-num" data-int="true" data-step="1"><span class="drag-num-handle">#</span><input type="number" value="1"></div>' : '<div class="opt-field-empty">None · 根级 HLOD 组</div>') +
                  "</div></div>", { stack: "xs" }) +
                rowHtml("16a · Vec&lt;String&gt;", "data_layers: Vec<String>", "Tag 胶囊列表，按 Enter 新增，点 × 移除。",
                  '<div class="tag-list-box">' +
                    st.tags.map(function (t, i) {
                      return '<span class="tag-chip">' + NS.escHtml(t) + '<button type="button" data-del-tag="' + i + '" aria-label="移除">' + NS.icon("close", "sm") + "</button></span>";
                    }).join("") +
                    '<input class="tag-list-input" id="tu-tag-input" placeholder="+ 输入图层按 Enter">' +
                  "</div>", { fullWidth: true }) +
                rowHtml("16b · Array 列表", "lod_slots: Vec<Item>", "双向实时绑定，支持 + 添加项、上下排序与单项删除。",
                  '<div class="array-list">' +
                    st.arrayItems.map(function (it, i) {
                      return '<div class="array-item"><span class="array-idx">[' + i + ']</span><input class="fx-input" data-arr-idx="' + i + '" style="flex:1;" value="' + NS.escHtml(it) + '"><button type="button" class="btn ghost sm icon-only" data-arr-up="' + i + '" ' + (i === 0 ? "disabled" : "") + ">" + NS.icon("arrowUp", "sm") + '</button><button type="button" class="btn ghost sm icon-only" data-arr-del="' + i + '">' + NS.icon("trash", "sm") + "</button></div>";
                    }).join("") +
                    '<button type="button" class="btn sm" id="tu-arr-add" style="align-self:flex-start;">' + NS.icon("plus", "sm") + "添加项</button>" +
                  "</div>", { fullWidth: true }) +
                rowHtml("17 · Struct / AABB", "bounds_override", "支持嵌套结构、包围盒 Min/Max 与包围球 Center/Radius。",
                  '<div class="struct-subbox">' +
                    '<div class="prop-row vec3-row"><span class="prop-label-text">AABB Min (m)</span><div class="prop-vec-grid cols-3"><div class="drag-num"><span class="drag-num-handle axis-x">X</span><input type="number" value="-4.0"></div><div class="drag-num"><span class="drag-num-handle axis-y">Y</span><input type="number" value="0.0"></div><div class="drag-num"><span class="drag-num-handle axis-z">Z</span><input type="number" value="-4.0"></div></div></div>' +
                    '<div class="prop-row vec3-row"><span class="prop-label-text">AABB Max (m)</span><div class="prop-vec-grid cols-3"><div class="drag-num"><span class="drag-num-handle axis-x">X</span><input type="number" value="4.0"></div><div class="drag-num"><span class="drag-num-handle axis-y">Y</span><input type="number" value="3.5"></div><div class="drag-num"><span class="drag-num-handle axis-z">Z</span><input type="number" value="4.0"></div></div></div>' +
                    '<div class="prop-row stack-xs"><span class="prop-label-text">包围球半径</span><div class="drag-num"><span class="drag-num-handle">R</span><input type="number" value="5.92"><span class="drag-num-unit">m</span></div></div>' +
                  "</div>", { fullWidth: true }) +
                rowHtml("18 · Quat (四元数)", "orientation: Quat", "一键在欧拉角 (°) 与原始 XYZW 四元数分量间切换。",
                  '<div style="display:flex;flex-direction:column;gap:4px;">' +
                    '<div class="subbox-head"><span class="fx-badge ok">已归一化 |q|=1.000</span><div class="sub-tabs"><button type="button" class="sub-tab-btn' + (st.quatMode === "euler" ? " active" : "") + '" data-qmode="euler">欧拉角 (°)</button><button type="button" class="sub-tab-btn' + (st.quatMode === "xyzw" ? " active" : "") + '" data-qmode="xyzw">XYZW</button></div></div>' +
                    (st.quatMode === "euler"
                      ? '<div class="prop-vec-grid cols-3"><div class="drag-num"><span class="drag-num-handle axis-x">X</span><input type="number" value="0.0"></div><div class="drag-num"><span class="drag-num-handle axis-y">Y</span><input type="number" value="45.0"></div><div class="drag-num"><span class="drag-num-handle axis-z">Z</span><input type="number" value="0.0"></div></div>'
                      : '<div class="prop-vec-grid cols-4"><div class="drag-num"><span class="drag-num-handle axis-x">X</span><input type="number" value="0.00"></div><div class="drag-num"><span class="drag-num-handle axis-y">Y</span><input type="number" value="0.38"></div><div class="drag-num"><span class="drag-num-handle axis-z">Z</span><input type="number" value="0.00"></div><div class="drag-num"><span class="drag-num-handle axis-w">W</span><input type="number" value="0.92"></div></div>') +
                  "</div>", { fullWidth: true }) +
                rowHtml("19 · Mat4 (4×4 矩阵)", "inv_bind: Mat4", "可折叠 4×4 等宽网格 + 真实单位化与矩阵转置。",
                  '<div class="struct-subbox">' +
                    '<div class="subbox-head"><button type="button" class="btn ghost sm" id="tu-mat4-toggle">' + NS.icon(st.mat4Expanded ? "chevronDown" : "chevronRight", "sm") + (isIdentityMat4(st.mat4) ? "单位矩阵" : "变换矩阵") + '</button><div style="display:flex;gap:4px;"><button type="button" class="btn sm" id="tu-mat4-id">单位化</button><button type="button" class="btn sm" id="tu-mat4-tr">转置</button></div></div>' +
                    (st.mat4Expanded
                      ? '<div class="mat4-grid">' + st.mat4.map(function (v, idx) { return '<div class="drag-num"><input type="number" step="0.1" data-m4="' + idx + '" value="' + Number(v).toFixed(1) + '"></div>'; }).join("") + "</div>"
                      : "") +
                  "</div>", { fullWidth: true }) +
              "</div>" +
            "</div>" +
          "</div>" +
        "</div>" +
      "</div>";

    // Apply universal Read-Only Lock across ALL 19 Type UI controls (45/45 numeric boxes + buttons + inputs)
    const host = root.querySelector("#tu-controls-host");
    if (ro && host) {
      host.querySelectorAll(".drag-num, .prop-slider").forEach(function (el) { el.classList.add("disabled"); });
      host.querySelectorAll(".asset-ref-slot").forEach(function (el) { el.classList.add("is-readonly"); });
      host.querySelectorAll("input, textarea, button").forEach(function (el) { el.disabled = true; });
    }

    // Bind Type UI interactions
    const rerender = function () { renderTypeUi(root); };
    root.querySelector("#tu-toggle-desc").addEventListener("click", function () { st.showDesc = !st.showDesc; rerender(); });
    root.querySelector("#tu-toggle-narrow").addEventListener("click", function () { st.narrowInspector = !st.narrowInspector; rerender(); });
    root.querySelector("#tu-toggle-ro").addEventListener("click", function () { st.readOnly = !st.readOnly; rerender(); });

    if (ro) return;

    root.querySelector("#tu-color-rgba").addEventListener("click", function (e) {
      const btn = e.currentTarget;
      NS.openColorPicker(btn, {
        label: "基础色 (RGBA · sRGB)",
        value: st.rgbaColor,
        hasAlpha: true,
        onChange: function (rgba, hex) {
          st.rgbaColor = rgba.slice();
          st.rgbaHex = hex;
          btn.querySelector(".color-swatch-fill").style.background =
            "rgba(" + Math.round(rgba[0] * 255) + "," + Math.round(rgba[1] * 255) + "," + Math.round(rgba[2] * 255) + "," + rgba[3].toFixed(2) + ")";
          btn.querySelector(".color-swatch-text").textContent = hex + " · " + Math.round(rgba[3] * 100) + "%";
        },
      });
    });
    root.querySelector("#tu-color-hdr").addEventListener("click", function (e) {
      const btn = e.currentTarget;
      NS.openColorPicker(btn, {
        label: "自发光 (HDR · Linear)",
        value: st.hdrColor,
        hdr: true,
        intensity: st.hdrEv,
        onChange: function (rgb, hex, ev) {
          st.hdrColor = rgb.slice();
          st.hdrHex = hex;
          st.hdrEv = ev;
          btn.querySelector(".color-swatch-fill").style.background = hex;
          btn.querySelector(".color-swatch-text").textContent = hex + " · " + ev.toFixed(1) + "x";
        },
      });
    });

    root.querySelectorAll("[data-seg]").forEach(function (b) {
      b.addEventListener("click", function () { st.enumSeg = b.dataset.seg; rerender(); });
    });
    const enumSel = root.querySelector("#tu-enum-select");
    enumSel.addEventListener("click", function () {
      NS.openSelectPopover(enumSel, [
        { value: "nearest", label: "邻近采样 (Nearest)" },
        { value: "bilinear", label: "双线性过滤 (Bilinear)" },
        { value: "trilinear_aniso", label: "三线性各向异性 16x" },
        { value: "point_clamp", label: "点采样钳制 (Point Clamp)" },
      ], st.enumSelect, function (v, o) {
        st.enumSelect = v;
        st.enumSelectLabel = o.label;
        enumSel.querySelector(".prop-select-trigger-label").textContent = o.label;
      }, true);
    });

    const bfBtn = root.querySelector("#tu-bitflags-btn");
    bfBtn.addEventListener("click", function () {
      NS.openBitflagsPopover(bfBtn, {
        title: "渲染层位掩码 (32-bit)",
        mask: st.bitmask,
        layers: BITFLAG_LAYERS,
        onChange: function (nextMask) {
          st.bitmask = nextMask;
          bfBtn.querySelector(".prop-select-trigger-label").textContent = formatBitflagsLabel(nextMask);
        },
      });
    });

    root.querySelectorAll("[data-chbit]").forEach(function (b) {
      b.addEventListener("click", function () { st.channelMask ^= (1 << Number(b.dataset.chbit)); rerender(); });
    });

    function openAssetPicker(anchor) {
      const opts = NS.DATA.ASSETS.filter(function (a) { return a.kind === "Texture"; }).map(function (a) {
        return { value: a.uid, label: a.name + " (" + a.meta + ")", icon: "image", color: "var(--kind-texture)" };
      });
      NS.openSelectPopover(anchor, opts, st.assetRefUid, function (v, o) {
        st.assetRefUid = v;
        NS.notify("已绑定贴图：" + o.label, "ok");
        rerender();
      }, true);
    }
    root.querySelector("#tu-asset-pick").addEventListener("click", function (e) { openAssetPicker(e.currentTarget); });
    root.querySelector("#tu-asset-info").addEventListener("click", function (e) { openAssetPicker(e.currentTarget); });
    root.querySelector("#tu-asset-locate").addEventListener("click", function () {
      NS.notify("已在资源浏览器定位：" + (boundAsset ? boundAsset.name : "无"), "info");
    });
    root.querySelector("#tu-asset-clear").addEventListener("click", function () {
      st.assetRefUid = null;
      NS.notify("已清空贴图引用并恢复默认白贴图", "info");
      rerender();
    });
    root.querySelector("#tu-broken-clear").addEventListener("click", function () {
      NS.notify("已清除失效 IBL 断链引用", "warn");
    });

    function openEntityPicker(anchor) {
      const opts = NS.DATA.ENTITIES.map(function (ent) {
        return {
          value: ent.id,
          label: ent.name + " (#" + ent.id + " · " + ent.tag + ")",
          icon: ent.icon,
          color: ent.color,
        };
      });
      NS.openSelectPopover(anchor, opts, st.entityRefId, function (v, o) {
        st.entityRefId = v;
        NS.notify("已绑定目标实体：" + o.label, "ok");
        rerender();
      }, true);
    }
    root.querySelector("#tu-ent-pick").addEventListener("click", function (e) { openEntityPicker(e.currentTarget); });
    root.querySelector("#tu-ent-info").addEventListener("click", function (e) { openEntityPicker(e.currentTarget); });
    root.querySelector("#tu-ent-locate").addEventListener("click", function () {
      if (boundEnt) NS.notify("已跳转并聚焦目标实体：" + boundEnt.name + " (#" + boundEnt.id + ")", "info");
    });
    root.querySelector("#tu-ent-clear").addEventListener("click", function () {
      st.entityRefId = null;
      NS.notify("已清除实体引用", "info");
      rerender();
    });

    root.querySelector("#tu-opt-f32").addEventListener("change", function (e) { st.optFloatEnabled = e.target.checked; rerender(); });
    root.querySelector("#tu-opt-u32").addEventListener("change", function (e) { st.optIntEnabled = e.target.checked; rerender(); });

    const tagInp = root.querySelector("#tu-tag-input");
    tagInp.addEventListener("keydown", function (e) {
      if (e.key === "Enter" && tagInp.value.trim()) {
        st.tags.push(tagInp.value.trim());
        rerender();
      }
    });
    root.querySelectorAll("[data-del-tag]").forEach(function (b) {
      b.addEventListener("click", function () { st.tags.splice(Number(b.dataset.delTag), 1); rerender(); });
    });

    root.querySelectorAll("input[data-arr-idx]").forEach(function (inp) {
      inp.addEventListener("input", function () {
        st.arrayItems[Number(inp.dataset.arrIdx)] = inp.value;
      });
    });
    root.querySelector("#tu-arr-add").addEventListener("click", function () { st.arrayItems.push("Slot_" + st.arrayItems.length + "_Custom"); rerender(); });
    root.querySelectorAll("[data-arr-del]").forEach(function (b) {
      b.addEventListener("click", function () { st.arrayItems.splice(Number(b.dataset.arrDel), 1); rerender(); });
    });
    root.querySelectorAll("[data-arr-up]").forEach(function (b) {
      b.addEventListener("click", function () {
        const i = Number(b.dataset.arrUp);
        if (i > 0) { const tmp = st.arrayItems[i - 1]; st.arrayItems[i - 1] = st.arrayItems[i]; st.arrayItems[i] = tmp; rerender(); }
      });
    });

    root.querySelectorAll("[data-qmode]").forEach(function (b) {
      b.addEventListener("click", function () { st.quatMode = b.dataset.qmode; rerender(); });
    });

    root.querySelector("#tu-mat4-toggle").addEventListener("click", function () { st.mat4Expanded = !st.mat4Expanded; rerender(); });
    root.querySelectorAll("input[data-m4]").forEach(function (inp) {
      inp.addEventListener("input", function () {
        st.mat4[Number(inp.dataset.m4)] = parseFloat(inp.value) || 0;
      });
    });
    root.querySelector("#tu-mat4-id").addEventListener("click", function () {
      st.mat4 = [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1];
      NS.notify("已重置为 4×4 单位矩阵", "ok");
      rerender();
    });
    root.querySelector("#tu-mat4-tr").addEventListener("click", function () {
      const next = new Array(16);
      for (let r = 0; r < 4; r++) {
        for (let c = 0; c < 4; c++) {
          next[r * 4 + c] = st.mat4[c * 4 + r];
        }
      }
      st.mat4 = next;
      NS.notify("已完成 4×4 矩阵转置 (Mᵀ)", "ok");
      rerender();
    });

    root.querySelector("#tu-fix-diag").addEventListener("click", function () { NS.notify("已自动修正贴图 .meta 色彩空间为 Linear 并触发热重压", "ok"); });
  }

  function rowHtml(label, key, desc, controlHtml, opts) {
    opts = opts || {};
    const overridden = !!opts.overridden;
    const fullWidth = !!opts.fullWidth;
    const stackCls = opts.stack === "vec3" ? " vec3-row" : opts.stack === "narrow" ? " stack-narrow" : opts.stack === "xs" ? " stack-xs" : "";
    const tailHtml = (opts.tail || "") + (overridden ? '<button type="button" class="prop-reset-btn" data-tip="单字段重置为默认值">' + NS.icon("reset", "sm") + "</button>" : "");
    return '<div class="prop-row-wrap' + (overridden ? " overridden" : "") + '">' +
      '<div class="prop-row' + (fullWidth ? " full-width" : "") + stackCls + ' has-tail">' +
        '<div class="prop-label-cell"><span class="prop-label-text has-tip" data-rich-title="' + label + '" data-rich-key="' + key + '" data-rich-desc="' + desc + '">' + label + "</span></div>" +
        '<div class="prop-control-main">' + controlHtml + "</div>" +
        '<div class="prop-row-tail">' + tailHtml + "</div>" +
      "</div>" +
      (st.showDesc ? '<div class="prop-inline-desc">' + desc + "</div>" : "") +
    "</div>";
  }

  NS.renderTypeUi = renderTypeUi;
})(window);
