// Small, self-contained glTF 2.0 meshes for the physics acceptance project.
// Coordinates are in metres. Each primitive names its own Falx material slot.
function grid(slot, cols, rows, vertex, flip = false) {
  const positions = [], normals = [], uv = [], indices = [];
  for (let y = 0; y <= rows; y++) {
    for (let x = 0; x <= cols; x++) {
      const [p, n] = vertex(x, y);
      positions.push(...p);
      normals.push(...n);
      uv.push(x / cols, y / rows);
      if (x && y) {
        const a = (y - 1) * (cols + 1) + x - 1, b = a + cols + 1;
        indices.push(...(flip ? [a,b,a+1, b,b+1,a+1] : [a,a+1,b, b,a+1,b+1]));
      }
    }
  }
  return { slot, positions, normals, uv, indices };
}

// Share a single slot across all six faces. Round the edges slightly so that
// highlights separate the pieces even when the stack is perfectly aligned.
export function block(size, bevel) {
  const mesh = { slot: "main", positions: [], normals: [], uv: [], indices: [] };
  for (let k = 0; k < 3; k++) for (const sign of [-1, 1]) {
    const steps = bevel ? [-1, -0.5, 0.5, 1] : [-1, 1];
    const face = grid("main", steps.length - 1, steps.length - 1, (x, y) => {
      const d = [0, 0, 0];
      d[k] = sign;
      d[(k + 1) % 3] = steps[x];
      d[(k + 2) % 3] = steps[y];
      const dir = d.map((v, i) => i === k || (bevel && Math.abs(v) === 1) ? v : 0);
      const n = dir.map(v => v / Math.hypot(...dir));
      return [size.map((s, i) => Math.sign(d[i]) * (s / 2 - bevel) + n[i] * bevel), n];
    }, sign < 0);
    const base = mesh.positions.length / 3;
    mesh.indices.push(...face.indices.map(i => i + base));
    for (const key of ["positions", "normals", "uv"]) mesh[key].push(...face[key]);
  }
  return [mesh];
}

// A contrasting equator makes the ball's angular motion visible during Play.
export function ball(radius) {
  const parts = ["south", "stripe", "north"];
  const latitudes = [-Math.PI / 2, -0.12, 0.12, Math.PI / 2];
  return parts.map((slot, i) => {
    const rows = i === 1 ? 4 : 20;
    const part = grid(slot, 64, rows, (x, y) => {
      const a = x * Math.PI / 32, b = latitudes[i] + (latitudes[i + 1] - latitudes[i]) * y / rows;
      const n = [Math.cos(b) * Math.cos(a), Math.sin(b), -Math.cos(b) * Math.sin(a)];
      return [n.map(v => radius * v), n];
    });
    // Discard zero-area triangles at the poles.
    if (i !== 1) part.indices = part.indices.filter((_, index) =>
      i === 0 ? index >= 64 * 6 || index % 6 >= 3 : index < (rows - 1) * 64 * 6 || index % 6 < 3);
    return part;
  });
}

export function glb(parts) {
  const accessors = [], bufferViews = [], chunks = [];
  let byteLength = 0;
  function stream(values, type, bounds) {
    const indices = type === "SCALAR";
    const data = indices ? new Uint32Array(values) : new Float32Array(values);
    const index = accessors.length;
    const count = values.length / (indices ? 1 : Number(type.at(-1)));
    accessors.push({ type, count, componentType: indices ? 5125 : 5126, bufferView: index, ...bounds });
    bufferViews.push({ buffer: 0, byteOffset: byteLength, byteLength: data.byteLength });
    byteLength += data.byteLength;
    chunks.push(Buffer.from(data.buffer));
    return index;
  }
  const primitives = parts.map(({ slot, positions, normals, uv, indices }) => {
    const min = [Infinity, Infinity, Infinity], max = [-Infinity, -Infinity, -Infinity];
    for (const [i, v] of positions.entries()) {
      min[i % 3] = Math.min(min[i % 3], Math.fround(v));
      max[i % 3] = Math.max(max[i % 3], Math.fround(v));
    }
    return {
      attributes: {
        POSITION: stream(positions, "VEC3", { min, max }),
        NORMAL: stream(normals, "VEC3"),
        TEXCOORD_0: stream(uv, "VEC2"),
      },
      indices: stream(indices, "SCALAR"), extras: { falx_slot: slot },
    };
  });
  const json = JSON.stringify({
    asset: { version: "2.0" }, scene: 0, scenes: [{ nodes: [0] }], nodes: [{ mesh: 0 }],
    meshes: [{ primitives }], accessors, bufferViews, buffers: [{ byteLength }],
  });
  const header = Buffer.from(json.padEnd(Math.ceil(json.length / 4) * 4));
  const words = (...values) => Buffer.from(new Uint32Array(values).buffer);
  const data = Buffer.concat([
    words(0x46546c67, 2, 28 + header.length + byteLength, header.length, 0x4e4f534a),
    header, words(byteLength, 0x004e4942), ...chunks,
  ]);
  const bounds = (key, op) => [0,1,2].map(i =>
    op(...primitives.map(p => accessors[p.attributes.POSITION][key][i])));
  return { data, min: bounds("min", Math.min), max: bounds("max", Math.max) };
}
