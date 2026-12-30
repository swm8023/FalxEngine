import { bindingSamples, inspectVolume, sampleLabel, volumeComponent } from "../volumeScene.ts";
import type { ComponentValue } from "../types";
import type { VolumeBridge, VolumeGeometry, VolumePoint } from "../volume";
import type { Screen } from "../viewportMath";
import { volumeHandles, volumeWire, type VolumeHandle } from "./volumeGuide.ts";

export function readVolumeOverlay(api: VolumeBridge, path: number[], data: Record<string, ComponentValue>) {
  const listener = !!(data["falx.volume_listener"] || data["falx.camera"]);
  const consumer = listener || !!(data["falx.light"] || data["falx.environment"]);
  const binding = !!data["falx.volume_binding"];
  if (!data["falx.volume"] && !binding && !consumer) return;
  const { geometry, trace, error } = inspectVolume(api, path, binding || consumer);
  const samples = new Map<string, VolumePoint>();
  const candidates = new Map<string, number[]>();
  function collect(point?: VolumePoint | null, sources = trace?.candidates) {
    if (point) samples.set(JSON.stringify([point.position, point.fallback]), point);
    for (const source of sources ?? []) {
      if (source.local && source.path && source.entity !== geometry?.entity)
        candidates.set(source.path.join("/"), source.path);
    }
  }
  // A light's default point only applies in the absence of a sampling
  // override. An explicit listener or a camera also samples independently.
  if (listener || (consumer && !trace?.bindings.some(b => b.entity === geometry?.entity))) collect(geometry?.point);
  if (trace) {
    const owned = bindingSamples(trace, path);
    for (const entry of trace.declarations) {
      // A transform samples before pose propagation, other fields after it.
      if (!owned.has(entry.index)) collect(entry.point, []);
    }
    for (const b of trace.bindings) {
      if (b.entity === geometry?.entity || b.owners.some(o => o.entity === geometry?.entity)) collect(b.point, b.candidates);
    }
  }
  const others = candidates.size ? api.geometry([...candidates.values()]) : [];
  const local = volumeComponent("falx.volume_shape", data["falx.volume_shape"]);
  return { geometry, local, others, samples: [...samples.values()],
    error: error || (consumer && !geometry?.point ? "采样位置不可用" : undefined) };
}

export type VolumeOverlay = NonNullable<ReturnType<typeof readVolumeOverlay>>;

export function drawVolumeOverlay(c: CanvasRenderingContext2D, screen: Screen, overlay: VolumeOverlay, editable: boolean) {
  const { geometry, samples } = overlay;
  const handles: VolumeHandle[] = [];
  c.save();
  function region({ shape, volume, active }: VolumeGeometry, selected: boolean) {
    if (!shape || !volume || shape.kind === "global") return;
    c.globalAlpha = !active || !volume.enabled ? .38 : selected ? 1 : .62;
    const outline = (width: number) => {
      c.beginPath();
      for (const ring of volumeWire(shape, width)) {
        for (let i = 1; i < ring.length; i++) {
          const segment = screen.segment(ring[i-1], ring[i]);
          if (segment) { c.moveTo(...segment[0]); c.lineTo(...segment[1]); }
        }
      }
      c.setLineDash(width ? [4, 4] : []);
      c.strokeStyle = width ? "#ffcc72" : "#60e4d2";
      c.lineWidth = width ? 1.1 : 1.6;
      c.stroke();
    };
    outline(0);
    if (volume.blend_distance > 0) outline(volume.blend_distance);
    c.setLineDash([]);
    c.globalAlpha = 1;
  }
  for (const other of overlay.others) region(other, false);
  if (geometry) {
    region(geometry, true);
    if (editable && geometry.shape?.kind === overlay.local.kind) handles.push(...volumeHandles(screen, geometry));
  }
  c.font = "11px sans-serif";
  c.lineWidth = 3;
  const note = (text: string, x: number, y: number, color: string) => {
    c.strokeStyle = "#121a29";
    c.strokeText(text, x, y);
    c.fillStyle = color;
    c.fillText(text, x, y);
  };
  let line = 26;
  if (overlay.error) note("Volume · " + overlay.error, 12, line += 17, "#ffcc72");
  for (const sample of samples) {
    const point = sample.position && screen.project(sample.position);
    const color = sample.fallback ? "#ffcc72" : "#bbebff";
    if (!point) {
      note(sampleLabel(sample), 12, line += 17, color);
      continue;
    }
    const [x, y] = point;
    c.beginPath();
    c.arc(x, y, 5, 0, 2 * Math.PI);
    c.fillStyle = color;
    c.fill();
    c.strokeStyle = "#121a29";
    c.stroke();
    note("采样 " + sampleLabel(sample), x + 9, y - 9, color);
  }
  for (const handle of handles) {
    const width = handle.field === "blend_distance";
    c.save();
    c.translate(...handle.point);
    if (width) c.rotate(Math.PI / 4);
    c.lineWidth = 1.5;
    c.strokeStyle = "#121a29";
    c.fillStyle = width ? "#ffcc72" : "#60e4d2";
    c.fillRect(-4, -4, 8, 8);
    c.strokeRect(-4, -4, 8, 8);
    c.restore();
  }
  c.restore();
  return handles;
}
