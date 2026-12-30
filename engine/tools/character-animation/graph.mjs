// Bind the geometry and named clip subassets of the courier glTF.
export function courierGraph(skeleton, clipUid, { scenario = false, locomotion = false } = {}) {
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
  const graph = {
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
  if (scenario || locomotion) addDrill(graph, clipUid);
  if (locomotion) addLocomotion(graph);
  return graph;
}

function addLocomotion(graph) {
  graph.uid = "bc879675-4d4b-4c38-b0c1-1ccb7fe5fbbe";
  graph.parameters.find(p => p.name === "speed").default.float = 1;
  graph.parameters.push(
    { name: "stride", default: { float: 1 } },
    { name: "yaw", default: { float: 0 } },
  );
  const legs = () => ["Left", "Right"].map(side => ({
    thigh: side + "Thigh", shin: side + "Knee", ankle: side + "Foot",
    pole: [side === "Left" ? 0.13 : -0.13, 0.47, 0.65],
    sole_height: -graph.sockets.find(s => s.name === side + "Sole").translation[1],
  }));
  // Both slots feed inertia. Resolve contacts last so no later blend moves a planted foot.
  const nodes = graph.pose_graph.nodes;
  const output = nodes.pop();
  const x = output.position[0];
  nodes.push(
    { id: "inertial", kind: "inertial", input: output.input, duration: 0.16, position: [x, 0] },
    { id: "gait", kind: "gait", input: "inertial", pelvis: "Hips", spine: "Spine", legs: legs(),
      stride: 1, yaw: 0, stride_parameter: "stride", yaw_parameter: "yaw", position: [x + 248, 0] },
    // The authored stance clears the floor by up to 3 mm. Even Walk lifts over 6 cm.
    { id: "ground", kind: "ground", input: "gait", pelvis: "Hips", legs: legs(),
      plant: 0.005, release: 0.025, max_distance: 0.24, max_pelvis: 0.1, position: [x + 496, 0] },
    { ...output, input: "ground", position: [x + 744, 0] },
  );
}

function addDrill(graph, clipUid) {
  graph.uid = "dbff7a9d-5f9f-400a-9f68-afba6154f1f4";
  graph.parameters[0].default.float = 0;
  graph.parameters.push({ name: "upperWeight", default: { float: 1 } });
  // Aim within the upper branch. A full-body roll must be able to override it.
  graph.ik = [{ kind: "aim", name: "Look", bone: "Head", axis: [0, 0, 1], direction: [-0.3, 0.05, 1], weight: 0.65 }];
  graph.pose_graph = { nodes: [
    { id: "base", kind: "machine", position: [0, 0] },
    { id: "upper", kind: "slot", slot: "Upper", input: "base", position: [248, 212] },
    { id: "ik", kind: "ik", input: "upper", position: [496, 212] },
    { id: "upperBlend", kind: "blend", a: "base", b: "ik", parameter: "upperWeight", alpha: 1, position: [744, 0] },
    { id: "full", kind: "slot", slot: "Full", input: "upperBlend", position: [992, 0] },
    { id: "output", kind: "output", input: "full", position: [1240, 0] },
  ] };
  graph.initial = "Grounded";
  graph.groups = [
    { name: "Grounded", initial: "Idle", members: ["Idle", "Travel"] },
    { name: "Travel", initial: "Move", members: ["Move", "Sprint"] },
  ];
  const move = graph.states.find(state => state.name === "Move");
  graph.poses = [{ name: "Gait", pose: move.pose }];
  move.pose = { kind: "reference", name: "Gait" };
  graph.states.push({ name: "Sprint", pose: { kind: "reference", name: "Gait" } });
  graph.layout = {
    Grounded: [36, 36], Idle: [36, 178], Travel: [295, 178],
    Move: [295, 328], Sprint: [545, 328],
  };
  const speed = (op, value) => ({ parameter: "speed", op, value: { float: value } });
  const edge = (from, to, ...conditions) => ({ from, to, duration: 0.12, interrupt: true, conditions });
  graph.transitions = [
    edge("Idle", "Travel", speed("gt", 0.05)),
    edge("Travel", "Idle", speed("le", 0.05)),
    edge("Move", "Sprint", speed("ge", 2.5)),
    edge("Sprint", "Move", speed("lt", 2.5), speed("gt", 0.05)),
  ];

  const stage = (name, end, event, time) => ({
    name, asset: clipUid(name), end, looping: false, events: [{ name: event, time, socket: "Magazine" }],
  });
  graph.sockets.push({ name: "Magazine", bone: "LeftHand", translation: [0, -0.04, 0] });
  graph.clips.push(
    stage("ReloadOpen", 0.5, "Release", 0.25),
    stage("ReloadInsert", 0.625, "Seat", 0.5),
    stage("ReloadClose", 0.375, "Reloaded", 0.125),
  );
  graph.actions.push({
    name: "Reload", slot: "Upper", clip: "ReloadOpen", priority: 5, fade_in: 0.08, fade_out: 0.1,
    segments: [
      { name: "Insert", clip: "ReloadInsert", blend: 0.08, cancel: [] },
      { name: "Close", clip: "ReloadClose", blend: 0.06, cancel: [[0.125, 0.375]] },
    ],
  });
}
