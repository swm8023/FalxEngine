// Original, metre-scale mechanical courier. Bind axes are +Y up, +Z forward.
// Each rigid panel has its own joint influence, including the barrel on the right hand.
export function courier({ scenario = false } = {}) {
  const nodes = [], origins = [], joints = [], bones = new Map();
  const parts = { shell: [], trim: [], signal: [] };
  function bone(name, parent, translation) {
    const id = nodes.length;
    bones.set(name, id);
    nodes.push({ name, translation });
    if (parent) {
      const p = bones.get(parent);
      (nodes[p].children ??= []).push(id);
      joints.push(id);
      origins.push(translation.map((v, i) => v + origins[p][i]));
    } else {
      origins.push(translation);
    }
  }
  function panel(slot, name, offset, size) {
    const id = bones.get(name);
    const center = offset.map((v, i) => v + origins[id][i]);
    parts[slot].push({ joint: joints.indexOf(id), center, size });
  }

  bone("Root", null, [0, 0, 0]);
  bone("Hips", "Root", [0, 0.87, 0]);
  bone("Spine", "Hips", [0, 0.08, 0]);
  bone("Head", "Spine", [0, 0.48, 0]);
  panel("trim", "Hips", [0, 0, 0], [0.4, 0.16, 0.24]);
  panel("shell", "Spine", [0, 0.21, 0], [0.45, 0.4, 0.28]);
  panel("signal", "Spine", [0, 0.27, 0.145], [0.18, 0.05, 0.025]);
  panel("trim", "Spine", [0, 0.44, 0], [0.16, 0.12, 0.15]);
  panel("shell", "Head", [0, 0.14, 0], [0.35, 0.28, 0.29]);
  panel("trim", "Head", [0, 0.14, 0.14], [0.32, 0.13, 0.04]);
  for (const [side, sign] of [["Left", 1], ["Right", -1]]) {
    panel("signal", "Head", [0.075 * sign, 0.14, 0.16], [0.05, 0.075, 0.02]);
    bone(side + "Arm", "Spine", [0.31 * sign, 0.34, 0]);
    bone(side + "Elbow", side + "Arm", [0, -0.28, 0]);
    bone(side + "Hand", side + "Elbow", [0, -0.25, 0]);
    panel("shell", side + "Arm", [0, -0.09, 0], [0.15, 0.3, 0.19]);
    panel("trim", side + "Elbow", [0, -0.1, 0], [0.12, 0.3, 0.14]);
    panel("shell", side + "Hand", [0, -0.04, 0], [0.13, 0.12, 0.15]);

    bone(side + "Thigh", "Hips", [0.13 * sign, -0.045, 0]);
    bone(side + "Knee", side + "Thigh", [0, -0.355, 0]);
    bone(side + "Foot", side + "Knee", [0, -0.36, 0]);
    panel("trim", side + "Thigh", [0, -0.18, 0], [0.16, 0.36, 0.18]);
    panel("shell", side + "Knee", [0, -0.18, 0], [0.18, 0.34, 0.21]);
    panel("trim", side + "Foot", [0, -0.035, 0.05], [0.19, 0.15, 0.31]);
  }
  panel("trim", "RightHand", [0, -0.21, 0.035], [0.105, 0.26, 0.11]);
  panel("signal", "RightHand", [0, -0.35, 0.035], [0.12, 0.04, 0.125]);
  if (scenario) {
    panel("trim", "RightHand", [0, -0.138, -0.053], [0.09, 0.108, 0.077]);
    panel("signal", "RightHand", [0, -0.138, -0.097], [0.096, 0.116, 0.018]);
  }

  // Tightly packed, four-byte aligned views. Positions and inverse binds share the same origins.
  const accessors = [], bufferViews = [], chunks = [];
  let byteLength = 0;
  function accessor(type, data, extra = {}) {
    const componentType = data instanceof Float32Array ? 5126 : data instanceof Uint16Array ? 5123 : 5121;
    const count = data.length / { SCALAR: 1, VEC3: 3, VEC4: 4, MAT4: 16 }[type];
    const bufferView = bufferViews.push({ buffer: 0, byteOffset: byteLength, byteLength: data.byteLength }) - 1;
    chunks.push(Buffer.from(data.buffer));
    byteLength += data.byteLength;
    return accessors.push({ bufferView, componentType, count, type, ...extra }) - 1;
  }

  const inverseBindMatrices = accessor("MAT4", new Float32Array(joints.flatMap(id => {
    const [x, y, z] = origins[id];
    return [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, -x, -y, -z, 1];
  })));
  const primitives = Object.entries(parts).map(([slot, panels], material) => {
    const positions = [], normals = [], indices = [], ids = [], weights = [];
    for (const { joint, center, size } of panels) {
      for (let axis = 0; axis < 3; axis++) {
        for (const sign of [-1, 1]) {
          const first = positions.length / 3;
          const normal = [0, 0, 0];
          normal[axis] = sign;
          for (const [u, v] of [[-1, -1], [1, -1], [1, 1], [-1, 1]]) {
            const corner = [...normal];
            corner[(axis + 1) % 3] = u;
            corner[(axis + 2) % 3] = v * sign;
            positions.push(...corner.map((c, i) => center[i] + c * size[i] / 2));
            normals.push(...normal);
            ids.push(joint, 0, 0, 0);
            weights.push(255, 0, 0, 0);
          }
          indices.push(first, first + 1, first + 2, first, first + 2, first + 3);
        }
      }
    }
    const vertices = new Float32Array(positions);
    const bounds = fn => [0, 1, 2].map(d => fn(...vertices.filter((_, i) => i % 3 === d)));
    return {
      material, extras: { falx_slot: slot },
      indices: accessor("SCALAR", new Uint16Array(indices)),
      attributes: {
        POSITION: accessor("VEC3", vertices, { min: bounds(Math.min), max: bounds(Math.max) }),
        NORMAL: accessor("VEC3", new Float32Array(normals)),
        JOINTS_0: accessor("VEC4", new Uint8Array(ids)),
        WEIGHTS_0: accessor("VEC4", new Uint8Array(weights), { normalized: true }),
      },
    };
  });

  const animations = [];
  function animation(name, times) {
    const input = accessor("SCALAR", new Float32Array(times), { min: [0], max: [times.at(-1)] });
    const channels = [], samplers = [];
    animations.push({ name, channels, samplers });
    function track(node, path, type, values) {
      const output = accessor(type, new Float32Array(values.flat()));
      const sampler = samplers.push({ input, output, interpolation: "LINEAR" }) - 1;
      channels.push({ sampler, target: { node: bones.get(node), path } });
    }
    return {
      pitch: (name, angles) => track(name, "rotation", "VEC4",
        angles.map(a => [Math.sin(a / 2), 0, 0, Math.cos(a / 2)])),
      shoulder: (name, angles) => track(name, "rotation", "VEC4", angles.map(([pitch, cant]) => {
        // Rotate the arm in towards the receiver, then raise it in front of the body.
        const x = Math.sin(pitch / 2), w = Math.cos(pitch / 2);
        const z = Math.sin(cant / 2), c = Math.cos(cant / 2);
        return [x * c, -x * z, w * z, w * c];
      })),
      hips: heights => track("Hips", "translation", "VEC3", heights.map(y => [0, y, 0])),
    };
  }
  const idle = animation("Idle", [0, 1, 2]);
  idle.pitch("Spine", [0, -0.035, 0]);
  idle.pitch("Head", [0, 0.1, 0]);

  // Opposite feet land at the same phases for both gaits, at 1/8 and 5/8.
  const cycle = Array.from({ length: 33 }, (_, i) => i / 32);
  function phaseValue(values, t) {
    const index = Math.floor(t);
    const a = values[index % values.length], b = values[(index + 1) % values.length];
    return a + (b - a) * (t - index);
  }
  for (const [name, period, stride] of [["Walk", 1, 0.36], ["Run", 0.625, 0.68]]) {
    const gait = animation(name, cycle.map(t => t * period));
    const swing = [-0.85, -1, -0.5, 0, 0.5, 1, 0.6, -0.4];
    const bend = [0.65, 0, 0, 0, 0, 0, 1.15, 1.9];
    // Follow the supporting leg's vertical projection. Allow 3 mm for linear
    // interpolation of the curved height track between exact foot contacts.
    gait.hips(cycle.map(t => {
      const stance = phaseValue([0.5, 1, 0.5, 0], t * 8);
      return 0.87 - 0.715 * (1 - Math.cos(stride * stance)) + (stance === 1 ? 0 : 0.003);
    }));
    for (const [side, phase] of [["Left", 0], ["Right", 4]]) {
      const angles = samples => cycle.map(t => phaseValue(samples, t * 8 + phase) * stride);
      const thigh = angles(swing), knee = angles(bend);
      gait.pitch(side + "Thigh", thigh);
      gait.pitch(side + "Knee", knee);
      gait.pitch(side + "Foot", thigh.map((a, i) => -a - knee[i]));
      gait.pitch(side + "Arm", thigh.map(a => -a));
      gait.pitch(side + "Elbow", cycle.map(() => -stride * 0.75));
    }
  }
  // The centre of rotation descends as support passes from the shoulders to the hips.
  const rollTimes = Array.from({ length: 17 }, (_, i) => i / 16);
  const roll = animation("Roll", rollTimes);
  roll.hips([0.87, 0.89, 0.76, 0.72, 0.56, 0.67, 0.86, 0.83, 0.62,
    0.30, 0.18, 0.14, 0.16, 0.25, 0.62, 0.88, 0.87]);
  roll.pitch("Hips", [0, 0.1, 0.2, 0.625, 1.05, 1.575, 2.1, 2.62, Math.PI,
    3.66, 4.18, 4.705, 5.23, 5.655, 6.08, 6.18, 2 * Math.PI]);
  const tuck = angle => rollTimes.map(t => angle * Math.min(1, 4 * t, 4 * (1 - t)));
  roll.pitch("Spine", tuck(0.88));
  roll.pitch("Head", tuck(0.6));
  for (const side of ["Left", "Right"]) {
    roll.pitch(side + "Thigh", tuck(-2.3));
    roll.pitch(side + "Knee", tuck(2.28));
    roll.pitch(side + "Arm", tuck(-0.82));
    roll.pitch(side + "Elbow", tuck(-2.55));
  }
  const fire = animation("Fire", [0, 0.125, 0.16, 0.35, 0.5]);
  fire.pitch("RightArm", [0, -Math.PI / 2, -1.78, -1.57, 0]);
  fire.pitch("RightElbow", [0, 0, -0.15, 0, 0]);
  fire.pitch("Spine", [0, 0, -0.1, 0, 0]);

  if (scenario) {
    // Each stage starts at the previous stage's final pose, including the off hand.
    const rest = [[0, 0], 0, [0, 0], 0, 0];
    const ready = [[-0.8, 0.5], -0.9, [-0.32, -0.22], -0.46, 0.27];
    const seat = [[-0.78, 0.58], -0.92, [-0.84, -0.53], -0.72, 0.24];
    const stage = (name, times, frames) => {
      const clip = animation(name, times);
      clip.shoulder("RightArm", frames.map(f => f[0]));
      clip.pitch("RightElbow", frames.map(f => f[1]));
      clip.shoulder("LeftArm", frames.map(f => f[2]));
      clip.pitch("LeftElbow", frames.map(f => f[3]));
      clip.pitch("Head", frames.map(f => f[4]));
    };
    stage("ReloadOpen", [0, 0.25, 0.5], [
      rest, [[-0.51, 0.21], -0.55, [0.26, -0.15], -0.72, 0.14], ready,
    ]);
    stage("ReloadInsert", [0, 0.25, 0.5, 0.625], [
      ready, [[-0.8, 0.5], -0.9, [-0.69, -0.46], -0.51, 0.3],
      [[-0.84, 0.57], -0.96, [-0.9, -0.55], -0.74, 0.24], seat,
    ]);
    stage("ReloadClose", [0, 0.125, 0.375], [
      seat, [[-0.66, 0.28], -0.8, [-0.18, -0.3], -0.8, 0.12], rest,
    ]);
  }

  const material = (name, rgb) => ({
    name, pbrMetallicRoughness: { baseColorFactor: [...rgb, 1], metallicFactor: 0.25, roughnessFactor: 0.55 },
  });
  const body = nodes.push({ name: "Body", mesh: 0, skin: 0 }) - 1;
  return {
    asset: { version: "2.0", generator: "Falx courier fixture" },
    scene: 0, scenes: [{ nodes: [0, body] }], nodes,
    skins: [{ name: "Courier", skeleton: 0, joints, inverseBindMatrices }],
    meshes: [{ name: "Courier", primitives }],
    materials: [material("shell", [0.03, 0.55, 0.64]), material("trim", [0.03, 0.04, 0.08]),
      material("signal", [1, 0.38, 0.03])],
    animations, accessors, bufferViews,
    buffers: [{ byteLength, uri: "data:application/octet-stream;base64," + Buffer.concat(chunks).toString("base64") }],
  };
}
