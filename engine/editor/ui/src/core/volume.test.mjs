import test from "node:test";
import assert from "node:assert/strict";
import {
  VOLUME_ENTITY_MIME, dropVolumeEntity, volumeAddress, softEntityRef, newVolumeDocument, volumeJSON, isVolumeAsset,
} from "./volume.ts";

const root = "d916320b-d947-4444-8540-0830a9e82634";
const uid = "663fc6c4-9d1b-4b47-ba4e-1b4f60aae98f";

test("Volume addresses preserve placement across mounted and indexed hierarchies", () => {
  const owner = volumeAddress(root, 9);
  assert.deepEqual(softEntityRef(owner, volumeAddress(root, { key: "9" })), { kind: "self" });
  assert.deepEqual(softEntityRef(owner, volumeAddress(root, 3)), { kind: "local", source_id: 3 });
  const live = volumeAddress(root, { key: "1/3", live: { path: [1, 3], entity: "55" } });
  const other = volumeAddress(root, { key: "2/3" });
  assert.deepEqual(softEntityRef(live, other), { kind: "instance_path", root, path: [2, 3] });
  assert.deepEqual(softEntityRef(live, volumeAddress(root, { key: "1/4" })), { kind: "local", source_id: 4 });
  assert.throws(() => volumeAddress(root, { key: "@129" }));
  assert.throws(() => softEntityRef(owner, volumeAddress(uid, 3)));
});

test("Volume drops understand only source addresses in the current map", () => {
  const owner = volumeAddress(root, 7);
  const data = new Map([["text/plain", "99"]]);
  const transfer = { getData: type => data.get(type) || "" };
  assert.equal(dropVolumeEntity(owner, transfer), undefined);
  data.set(VOLUME_ENTITY_MIME, volumeJSON(volumeAddress(root, { key: "2/5" })));
  assert.deepEqual(dropVolumeEntity(owner, transfer), { kind: "instance_path", root, path: [2, 5] });
  data.set(VOLUME_ENTITY_MIME, volumeJSON({ root: uid, path: [5] }));
  assert.throws(() => dropVolumeEntity(owner, transfer));
  data.set(VOLUME_ENTITY_MIME, volumeJSON({ root, path: [0] }));
  assert.throws(() => dropVolumeEntity(owner, transfer));
});

test("Volume drafts use typed paths, stable keys and sparse values", () => {
  const type = newVolumeDocument("VolumeType", "/assets/fog", "Forest", uid);
  const profile = newVolumeDocument("VolumeProfile", "assets", "Morning", root);
  assert.equal(type.path, "assets/fog/Forest.volume-type.toml");
  assert.deepEqual(type.source.definition.key, { dynamic: uid });
  assert.equal(profile.path, "assets/Morning.volume.toml");
  assert.equal(profile.source.profile.uid, root);
  assert.ok(isVolumeAsset({ kind: "VolumeType" }) && isVolumeAsset({ kind: "VolumeProfile" }));
  assert.throws(() => newVolumeDocument("VolumeProfile", "assets/../private", "Morning", uid));
  assert.throws(() => volumeJSON({ hour: NaN }), /hour/);
  const disabled = { key: "density", enabled: false, source: { constant: { float: 0 } } };
  assert.deepEqual(JSON.parse(volumeJSON(disabled)), disabled);
});
