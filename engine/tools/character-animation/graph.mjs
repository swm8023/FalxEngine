// Bind the geometry and named clip subassets of the courier glTF.
export function courierGraph(skeleton, clipUid) {
  const motion = (time, distance) => ({ time, translation: [0, 0, distance] });
  function gait(name, end, distance) {
    const markers = [{ name: "Left", time: end / 8 }, { name: "Right", time: 5 * end / 8 }];
    return {
      name, asset: clipUid(name), end, markers,
      events: markers.map(({ name, time }) => ({
        name: "Footstep", time, socket: name + "Sole", payload: { foot: name },
      })),
      motion: [motion(0, 0), motion(end, distance)],
    };
  }
  const transition = (from, to, op) => ({
    from, to, duration: 0.12, conditions: [{ parameter: "speed", op, value: { float: 0.05 } }],
  });
  return {
    uid: "1b1db482-5dfe-47b9-90c6-142bed72ac33",
    skeleton,
    parameters: [{ name: "speed", default: { float: 1 } }],
    clips: [
      { name: "Idle", asset: clipUid("Idle"), end: 2 },
      gait("Walk", 1, 1),
      gait("Run", 0.625, 1.875),
      {
        name: "Roll", asset: clipUid("Roll"), end: 1, looping: false,
        motion: [motion(0, 0), motion(0.125, 0.1), motion(0.75, 1.9), motion(1, 2)],
        events: [{ name: "Invulnerable", time: 0.125, end: 0.625 }],
        curves: [{ name: "FootIK", keys: [[0, 1], [0.125, 0], [0.75, 0], [1, 1]] }],
      },
      {
        name: "Fire", asset: clipUid("Fire"), end: 0.5, looping: false,
        events: [{ name: "Fire", time: 0.125, socket: "Muzzle", payload: { rounds: 1 } }],
      },
    ],
    initial: "Idle",
    states: [
      { name: "Idle", pose: { kind: "clip", clip: "Idle" } },
      { name: "Move", pose: {
        kind: "blend1d", x: "speed", samples: [{ x: 1, clip: "Walk" }, { x: 3, clip: "Run" }],
      } },
    ],
    transitions: [transition("Idle", "Move", "gt"), transition("Move", "Idle", "le")],
    masks: [{ name: "UpperBody", branches: [{ bone: "Root/Hips/Spine" }] }],
    slots: [{ name: "Upper", mask: "UpperBody" }, { name: "Full" }],
    actions: [
      { name: "Fire", slot: "Upper", clip: "Fire", priority: 1, fade_in: 0.08, fade_out: 0.1 },
      {
        name: "Roll", slot: "Full", clip: "Roll", priority: 10, fade_in: 0.1, fade_out: 0.15,
        sections: [{ name: "Drive", time: 0 }, { name: "Recover", time: 0.75 }],
        cancel: [[0.75, 1]], blocks: ["Upper"],
      },
    ],
    sockets: [
      { name: "Muzzle", bone: "RightHand", translation: [0, -0.37, 0.035],
        rotation: [Math.SQRT1_2, 0, 0, Math.SQRT1_2] },
      { name: "LeftSole", bone: "LeftFoot", translation: [0, -0.11, 0.05] },
      { name: "RightSole", bone: "RightFoot", translation: [0, -0.11, 0.05] },
    ],
  };
}
