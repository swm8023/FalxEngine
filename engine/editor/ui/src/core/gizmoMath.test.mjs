import assert from "node:assert/strict";
import test from "node:test";
import {
  computeGizmoScale,
  eulerDegToQuat,
  maskWeightColorToken,
  projectWorldToScreen,
  quatFromAxisAngle,
  quatMul,
  quatToEulerDeg,
  rayAxisClosestT,
  rayPlaneIntersect,
  rotateVecByQuat,
  screenToWorldRay,
} from "./gizmoMath.ts";

// Column-major matrix helpers mirroring FalxEngine `CameraPose::viewport_projection`
// (right-handed, Y-up, DirectX clip depth [0, w]).
function mulMat4(a, b) {
  const out = new Array(16).fill(0);
  for (let col = 0; col < 4; col++) {
    for (let row = 0; row < 4; row++) {
      let sum = 0;
      for (let k = 0; k < 4; k++) {
        sum += a[k * 4 + row] * b[col * 4 + k];
      }
      out[col * 4 + row] = sum;
    }
  }
  return out;
}

function invertMat4(m) {
  const inv = new Array(16);
  inv[0] =
    m[5] * m[10] * m[15] -
    m[5] * m[11] * m[14] -
    m[9] * m[6] * m[15] +
    m[9] * m[7] * m[14] +
    m[13] * m[6] * m[11] -
    m[13] * m[7] * m[10];
  inv[4] =
    -m[4] * m[10] * m[15] +
    m[4] * m[11] * m[14] +
    m[8] * m[6] * m[15] -
    m[8] * m[7] * m[14] -
    m[12] * m[6] * m[11] +
    m[12] * m[7] * m[10];
  inv[8] =
    m[4] * m[9] * m[15] -
    m[4] * m[11] * m[13] -
    m[8] * m[5] * m[15] +
    m[8] * m[7] * m[13] +
    m[12] * m[5] * m[11] -
    m[12] * m[7] * m[9];
  inv[12] =
    -m[4] * m[9] * m[14] +
    m[4] * m[10] * m[13] +
    m[8] * m[5] * m[14] -
    m[8] * m[6] * m[13] -
    m[12] * m[5] * m[10] +
    m[12] * m[6] * m[9];

  inv[1] =
    -m[1] * m[10] * m[15] +
    m[1] * m[11] * m[14] +
    m[9] * m[2] * m[15] -
    m[9] * m[3] * m[14] -
    m[13] * m[2] * m[11] +
    m[13] * m[3] * m[10];
  inv[5] =
    m[0] * m[10] * m[15] -
    m[0] * m[11] * m[14] -
    m[8] * m[2] * m[15] +
    m[8] * m[3] * m[14] +
    m[12] * m[2] * m[11] -
    m[12] * m[3] * m[10];
  inv[9] =
    -m[0] * m[9] * m[15] +
    m[0] * m[11] * m[13] +
    m[8] * m[1] * m[15] -
    m[8] * m[3] * m[13] -
    m[12] * m[1] * m[11] +
    m[12] * m[3] * m[9];
  inv[13] =
    m[0] * m[9] * m[14] -
    m[0] * m[10] * m[13] -
    m[8] * m[1] * m[14] +
    m[8] * m[2] * m[13] +
    m[12] * m[1] * m[10] -
    m[12] * m[2] * m[9];

  inv[2] =
    m[1] * m[6] * m[15] -
    m[1] * m[7] * m[14] -
    m[5] * m[2] * m[15] +
    m[5] * m[3] * m[14] +
    m[13] * m[2] * m[7] -
    m[13] * m[3] * m[6];
  inv[6] =
    -m[0] * m[6] * m[15] +
    m[0] * m[7] * m[14] +
    m[4] * m[2] * m[15] -
    m[4] * m[3] * m[14] -
    m[12] * m[2] * m[7] +
    m[12] * m[3] * m[6];
  inv[10] =
    m[0] * m[5] * m[15] -
    m[0] * m[7] * m[13] -
    m[4] * m[1] * m[15] +
    m[4] * m[3] * m[13] +
    m[12] * m[1] * m[7] -
    m[12] * m[3] * m[5];
  inv[14] =
    -m[0] * m[5] * m[14] +
    m[0] * m[6] * m[13] +
    m[4] * m[1] * m[14] -
    m[4] * m[2] * m[13] -
    m[12] * m[1] * m[6] +
    m[12] * m[2] * m[5];

  inv[3] =
    -m[1] * m[6] * m[11] +
    m[1] * m[7] * m[10] +
    m[5] * m[2] * m[11] -
    m[5] * m[3] * m[10] -
    m[9] * m[2] * m[7] +
    m[9] * m[3] * m[6];
  inv[7] =
    m[0] * m[6] * m[11] -
    m[0] * m[7] * m[10] -
    m[4] * m[2] * m[11] +
    m[4] * m[3] * m[10] +
    m[8] * m[2] * m[7] -
    m[8] * m[3] * m[6];
  inv[11] =
    -m[0] * m[5] * m[11] +
    m[0] * m[7] * m[9] +
    m[4] * m[1] * m[11] -
    m[4] * m[3] * m[9] -
    m[8] * m[1] * m[7] +
    m[8] * m[3] * m[5];
  inv[15] =
    m[0] * m[5] * m[10] -
    m[0] * m[6] * m[9] -
    m[4] * m[1] * m[10] +
    m[4] * m[2] * m[9] +
    m[8] * m[1] * m[6] -
    m[8] * m[2] * m[5];

  const det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
  assert.ok(Math.abs(det) > 1e-12, "Matrix must be invertible");
  const invDet = 1 / det;
  return inv.map((v) => v * invDet);
}

function makeCameraMatrices(eye, lookAt, fovY, aspect, near, far) {
  const f = [lookAt[0] - eye[0], lookAt[1] - eye[1], lookAt[2] - eye[2]];
  const fLen = Math.hypot(...f);
  const forward = [f[0] / fLen, f[1] / fLen, f[2] / fLen];
  const rRaw = [-forward[2], 0, forward[0]]; // cross(forward, [0, 1, 0])
  const rLen = Math.hypot(...rRaw);
  const right = rLen < 1e-6 ? [1, 0, 0] : [rRaw[0] / rLen, rRaw[1] / rLen, rRaw[2] / rLen];
  const up = [
    right[1] * forward[2] - right[2] * forward[1],
    right[2] * forward[0] - right[0] * forward[2],
    right[0] * forward[1] - right[1] * forward[0],
  ];
  const back = [-forward[0], -forward[1], -forward[2]];
  const tx = -(right[0] * eye[0] + right[1] * eye[1] + right[2] * eye[2]);
  const ty = -(up[0] * eye[0] + up[1] * eye[1] + up[2] * eye[2]);
  const tz = -(back[0] * eye[0] + back[1] * eye[1] + back[2] * eye[2]);
  const view = [
    right[0], up[0], back[0], 0,
    right[1], up[1], back[1], 0,
    right[2], up[2], back[2], 0,
    tx, ty, tz, 1,
  ];
  const fy = 1 / Math.tan(fovY * 0.5);
  const fx = fy / aspect;
  const a = far / (near - far);
  const b = (near * far) / (near - far);
  const proj = [
    fx, 0, 0, 0,
    0, fy, 0, 0,
    0, 0, a, -1,
    0, 0, b, 0,
  ];
  const viewProj = mulMat4(proj, view);
  return { viewProj, invViewProj: invertMat4(viewProj) };
}

function assertVec3Close(actual, expected, eps = 1e-5, label = "vec3") {
  assert.ok(actual !== null, `${label} should not be null`);
  for (let i = 0; i < 3; i++) {
    assert.ok(
      Math.abs(actual[i] - expected[i]) <= eps,
      `${label}[${i}] mismatch: got ${actual[i]}, expected ${expected[i]} (eps=${eps})`
    );
  }
}

test("projectWorldToScreen & screenToWorldRay round-trip accurately and reject behind-camera points", () => {
  const eye = [3.5, 2.2, 5.0];
  const lookAt = [0, 1.0, 0];
  const { viewProj, invViewProj } = makeCameraMatrices(eye, lookAt, 0.9, 16 / 9, 0.05, 200);

  // Look-at point projects to exact screen center.
  const centerUv = projectWorldToScreen(viewProj, lookAt);
  assert.ok(centerUv !== null);
  assert.ok(Math.abs(centerUv[0] - 0.5) < 1e-6);
  assert.ok(Math.abs(centerUv[1] - 0.5) < 1e-6);

  // Round-trip multiple world points through project -> unproject ray.
  const samples = [
    [0, 1.0, 0],
    [0.8, 1.6, -0.4],
    [-1.1, 0.2, 0.7],
    [0.25, 2.1, -1.8],
  ];
  for (const pt of samples) {
    const uv = projectWorldToScreen(viewProj, pt);
    assert.ok(uv !== null, `point ${pt} should project`);
    const ray = screenToWorldRay(invViewProj, uv[0], uv[1]);
    assert.ok(ray !== null, "screenToWorldRay should succeed");
    const dirLen = Math.hypot(...ray.dir);
    assert.ok(Math.abs(dirLen - 1) < 1e-6, "ray.dir must be unit length");

    const toPt = [pt[0] - ray.origin[0], pt[1] - ray.origin[1], pt[2] - ray.origin[2]];
    const t = toPt[0] * ray.dir[0] + toPt[1] * ray.dir[1] + toPt[2] * ray.dir[2];
    assert.ok(t > 0, "projected point must lie in front of near-plane ray origin");
    const closest = [
      ray.origin[0] + ray.dir[0] * t,
      ray.origin[1] + ray.dir[1] * t,
      ray.origin[2] + ray.dir[2] * t,
    ];
    assertVec3Close(closest, pt, 1e-6, `round-trip(${pt.join(",")})`);
  }

  // Point strictly behind the camera must return null.
  const behind = [eye[0] + 3.5, eye[1] + 1.2, eye[2] + 5.0];
  assert.equal(projectWorldToScreen(viewProj, behind), null);
});

test("rayAxisClosestT recovers world-space drag delta to < 1e-4 precision", () => {
  const eye = [2.6, 1.8, 4.2];
  const lookAt = [0, 1.0, 0];
  const { viewProj, invViewProj } = makeCameraMatrices(eye, lookAt, 0.85, 4 / 3, 0.05, 150);

  const origin = [0.2, 1.1, -0.15];
  const axes = [
    [1, 0, 0],
    [0, 1, 0],
    [0, 0, 1],
    [0.6, 0.8, 0],
  ];
  const expectedDelta = 0.3725;

  for (const axis of axes) {
    const startPt = origin;
    const endPt = [
      origin[0] + axis[0] * expectedDelta,
      origin[1] + axis[1] * expectedDelta,
      origin[2] + axis[2] * expectedDelta,
    ];
    const uv0 = projectWorldToScreen(viewProj, startPt);
    const uv1 = projectWorldToScreen(viewProj, endPt);
    assert.ok(uv0 && uv1);
    const ray0 = screenToWorldRay(invViewProj, uv0[0], uv0[1]);
    const ray1 = screenToWorldRay(invViewProj, uv1[0], uv1[1]);
    assert.ok(ray0 && ray1);

    const t0 = rayAxisClosestT(ray0.origin, ray0.dir, origin, axis);
    const t1 = rayAxisClosestT(ray1.origin, ray1.dir, origin, axis);
    assert.ok(t0 !== null && t1 !== null);
    assert.ok(
      Math.abs(t1 - t0 - expectedDelta) < 1e-4,
      `axis ${axis} drag delta error too large: got ${t1 - t0}, expected ${expectedDelta}`
    );
  }

  // Parallel ray/axis or degenerate axis returns null.
  assert.equal(rayAxisClosestT([0, 0, 5], [1, 0, 0], [0, 1, 0], [1, 0, 0]), null);
  assert.equal(rayAxisClosestT([0, 0, 5], [0, 0, -1], [0, 0, 0], [0, 0, 0]), null);
});

test("rayPlaneIntersect hits arbitrary planes and rejects parallel or behind-ray planes", () => {
  const hitGround = rayPlaneIntersect([1, 4, 2], [0, -1, 0], [0, 0.5, 0], [0, 1, 0]);
  assertVec3Close(hitGround, [1, 0.5, 2], 1e-6, "ground plane hit");

  // Oblique plane through [0, 1, 0] with normal (1, 1, 0)/sqrt(2)
  const invSqrt2 = Math.SQRT1_2;
  const hitTilted = rayPlaneIntersect(
    [3, 1, -2],
    [-1, 0, 0],
    [0, 1, 0],
    [invSqrt2, invSqrt2, 0]
  );
  assertVec3Close(hitTilted, [0, 1, -2], 1e-6, "tilted plane hit");

  // Parallel ray returns null.
  assert.equal(rayPlaneIntersect([0, 2, 0], [1, 0, 0], [0, 0, 0], [0, 1, 0]), null);
  // Plane behind ray origin returns null.
  assert.equal(rayPlaneIntersect([0, 2, 0], [0, 1, 0], [0, 0, 0], [0, 1, 0]), null);
});

test("eulerDegToQuat & quatToEulerDeg round-trip across EulerRot::XYZEx angles including gimbal lock", () => {
  const cases = [
    [0, 0, 0],
    [45, 0, 0],
    [0, -60, 0],
    [0, 0, 125],
    [25, -40, 75],
    [-135, 30, -80],
    [15, 62.5, -110],
    [-12, -84, 165],
  ];

  const probe = [0.37, -1.25, 0.88];

  for (const deg of cases) {
    const q = eulerDegToQuat(deg);
    const norm = Math.hypot(...q);
    assert.ok(Math.abs(norm - 1) < 1e-6, "eulerDegToQuat must produce unit quaternion");

    // Verify extrinsic XYZ order: Rz * Ry * Rx.
    const qx = quatFromAxisAngle([1, 0, 0], (deg[0] * Math.PI) / 180);
    const qy = quatFromAxisAngle([0, 1, 0], (deg[1] * Math.PI) / 180);
    const qz = quatFromAxisAngle([0, 0, 1], (deg[2] * Math.PI) / 180);
    const expected = quatMul(qz, quatMul(qy, qx));
    assertVec3Close(
      rotateVecByQuat(q, probe),
      rotateVecByQuat(expected, probe),
      1e-6,
      `XYZEx order(${deg.join(",")})`
    );

    // Round-trip angles directly (non-gimbal domain).
    const back = quatToEulerDeg(q);
    assertVec3Close(back, deg, 1e-4, `euler round-trip(${deg.join(",")})`);
  }

  // Gimbal lock (+90° and -90° Y): reconstructed quaternion must produce identical 3D rotation.
  for (const deg of [
    [35, 90, -20],
    [-40, -90, 55],
  ]) {
    const q1 = eulerDegToQuat(deg);
    const euler = quatToEulerDeg(q1);
    const q2 = eulerDegToQuat(euler);
    assertVec3Close(
      rotateVecByQuat(q2, probe),
      rotateVecByQuat(q1, probe),
      1e-5,
      `gimbal-lock rotation(${deg.join(",")})`
    );
  }
});

test("quatFromAxisAngle, quatMul, and rotateVecByQuat obey right-handed 3D rotations", () => {
  const rx90 = quatFromAxisAngle([1, 0, 0], Math.PI / 2);
  const ry90 = quatFromAxisAngle([0, 1, 0], Math.PI / 2);
  const rz90 = quatFromAxisAngle([0, 0, 1], Math.PI / 2);

  assertVec3Close(rotateVecByQuat(rx90, [0, 1, 0]), [0, 0, 1], 1e-6, "Rx(90) * +Y = +Z");
  assertVec3Close(rotateVecByQuat(ry90, [0, 0, 1]), [1, 0, 0], 1e-6, "Ry(90) * +Z = +X");
  assertVec3Close(rotateVecByQuat(rz90, [1, 0, 0]), [0, 1, 0], 1e-6, "Rz(90) * +X = +Y");

  // Non-unit axis is normalized cleanly.
  const ryNonUnit = quatFromAxisAngle([0, 5, 0], Math.PI / 2);
  assertVec3Close(rotateVecByQuat(ryNonUnit, [0, 0, 1]), [1, 0, 0], 1e-6, "non-unit axis");

  // Composition: (ry90 * rx90) applied to v equals ry90(rx90(v)).
  const v = [0.2, 0.7, -0.5];
  const composed = quatMul(ry90, rx90);
  assertVec3Close(
    rotateVecByQuat(composed, v),
    rotateVecByQuat(ry90, rotateVecByQuat(rx90, v)),
    1e-6,
    "quatMul composition"
  );
});

test("maskWeightColorToken maps bands exclusively to CSS tokens and computeGizmoScale scales with distance", () => {
  assert.equal(maskWeightColorToken(-0.1), "var(--text-muted)");
  assert.equal(maskWeightColorToken(0), "var(--text-muted)");
  assert.equal(maskWeightColorToken(0.01), "var(--text-muted)");
  assert.equal(maskWeightColorToken(Number.NaN), "var(--text-muted)");

  assert.equal(maskWeightColorToken(0.02), "var(--info)");
  assert.equal(maskWeightColorToken(0.349), "var(--info)");

  assert.equal(maskWeightColorToken(0.35), "var(--warn)");
  assert.equal(maskWeightColorToken(0.699), "var(--warn)");

  assert.equal(maskWeightColorToken(0.7), "var(--danger)");
  assert.equal(maskWeightColorToken(1.0), "var(--danger)");

  for (const w of [0, 0.2, 0.5, 0.9]) {
    const token = maskWeightColorToken(w);
    assert.match(token, /^var\(--[a-z0-9-]+\)$/);
  }

  const nearScale = computeGizmoScale([0, 0, 2], [0, 0, 0], 0.2);
  const farScale = computeGizmoScale([0, 0, 6], [0, 0, 0], 0.2);
  assert.ok(Math.abs(nearScale - 0.4) < 1e-6);
  assert.ok(Math.abs(farScale - 1.2) < 1e-6);
  assert.ok(computeGizmoScale([1, 1, 1], [1, 1, 1]) >= 0.05);
});
