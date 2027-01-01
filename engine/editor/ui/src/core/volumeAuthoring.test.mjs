import assert from "node:assert/strict";
import test from "node:test";
import { newVolumeDocument, volumeJSON } from "./volume.ts";
import * as author from "./volumeAuthoring.ts";

const uid = "663fc6c4-9d1b-4b47-ba4e-1b4f60aae98f";
const rain = "d916320b-d947-4444-8540-0830a9e82634";

function forest() {
  const type = newVolumeDocument("VolumeType", "/assets", "Forest", uid);
  const profile = newVolumeDocument("VolumeProfile", "/assets", "Rain", rain);
  const definition = type.source.definition;
  definition.fields = [
    { key: "amount", default: { float: 1 }, min: 0, max: 1 },
    { key: "lit", default: { bool: true } },
    { key: "sky", default: { color: [4, 1, 0] }, semantic: "linear_rgb" },
  ];
  const group = author.newGroup(definition, "Forest");
  profile.source.profile.groups.push(group);
  return { type, profile, definition, group };
}

test("group identity uses the registered key and version, independent of the label", () => {
  for (const key of [{ native: "engine.post_fog" }, { native: "game.rain" }, { dynamic: uid }]) {
    const def = { key, display_name: "Rain", version: 3, fields: [] };
    assert.deepEqual(author.newGroup(def, "Storm"), { type_key: key, version: 3, id: "Storm", fields: [] });
  }
});

test("different Volume source extensions share the same package namespace", () => {
  const { type } = forest();
  assert.throws(() => author.checkNewPath("assets/Forest.volume.toml", [type], []), /Forest/);
  assert.throws(() => author.checkNewPath("assets/Rain.volume-type.toml", [], [{ packagePath: "/assets/Rain" }]), /Rain/);
  assert.doesNotThrow(() => author.checkNewPath("assets/sub/Forest.volume.toml", [type], []));
});

test("native f32 boundaries compare at stored precision, integers retain their full range", () => {
  const { definition, type } = forest();
  definition.fields = [{ key: "strength", default: { float: 0.7 }, max: Math.fround(0.7) },
    { key: "budget", default: { int: 2147483647 }, max: 2147483647 }];
  assert.doesNotThrow(() => author.prepareEdits([{ edit: type }], []));
  definition.fields[0].default.float = 0.701;
  assert.throws(() => author.prepareEdits([{ edit: type }], []), /strength/);
});

test("pure data drafts keep explicit defaults, zero and false after reorder, rename and disabling", () => {
  const { type, profile, definition, group } = forest();
  const [amount, lit, sky] = definition.fields;
  author.editField(group, amount, { enabled: true, source: { constant: { float: 0 } } });
  author.editField(group, lit, { enabled: true, source: { constant: { bool: false } } });
  author.editField(group, sky, { enabled: true });
  definition.fields.reverse();
  amount.display_name = "湿度";
  author.editField(group, amount, { enabled: false });
  const drafts = [{ edit: type }, { edit: profile }];
  const [, reopened] = JSON.parse(volumeJSON(author.prepareEdits(drafts, [])));
  const values = reopened.source.profile.groups[0];
  assert.deepEqual(values.fields, [
    { key: "amount", enabled: false, source: { constant: { float: 0 } } },
    { key: "lit", enabled: true, source: { constant: { bool: false } } },
    { key: "sky", enabled: true, source: { constant: { color: [4, 1, 0] } } },
  ]);
  author.editField(values, amount, { enabled: true });
  assert.equal(values.fields[0].source.constant.float, 0);
  assert.equal(group.fields[0].enabled, false);
});

test("HDR gradient preserves linear components, interpolation and UID keys, including disabled data", () => {
  const { type, profile, group, definition } = forest();
  const texture = { key: "texture", default: { resource: rain } };
  definition.fields.push(texture);
  const keys = [{ hour: 23, value: { color: [2, 0, 1] } }, { hour: 1, value: { color: [6, 3, 0] } }];
  author.editField(group, definition.fields[2], { enabled: true, source: { track: { interpolation: "smoothstep", keys } } });
  author.editField(group, definition.fields[2], { enabled: false });
  author.editField(group, texture, { enabled: true, source: { track: { keys: [{ hour: 0, value: { resource: uid } }] } } });
  const [, data] = author.prepareEdits([{ edit: type }, { edit: profile }], []);
  const fields = data.source.profile.groups[0].fields;
  assert.deepEqual(fields[0].source.track, { interpolation: "smoothstep", keys: keys.toReversed() });
  assert.equal(fields[1].source.track.keys[0].value.resource, uid);
  assert.equal(group.fields[0].source.track.keys[0].hour, 23, "validation must not mutate the open draft");
});

test("invalid tracks identify the source, group and field, including duplicate hours across midnight", () => {
  const { profile, group, definition } = forest();
  const track = { keys: [] };
  group.fields.push({ key: "amount", enabled: true, source: { track } });
  const prepare = () => author.prepareEdits([{ edit: profile }], [definition]);
  assert.throws(prepare, /Rain\.volume.*Forest.*amount.*空/);
  group.fields[0].enabled = false;
  assert.doesNotThrow(prepare);
  track.keys.push({ hour: -1, value: { float: 0 } }, { hour: 23, value: { float: 1 } });
  assert.throws(prepare, /amount.*重复/);
  track.keys[1].hour = 0;
  for (const value of [{ float: NaN }, { float: 2 }, { bool: false }]) {
    track.keys[1].value = value;
    assert.throws(prepare, /Rain\.volume.*Forest.*amount/);
  }
});

test("invalid definition and sparse overrides block the entire batch before write", async () => {
  const { type, definition, profile, group } = forest();
  const drafts = [{ edit: type }, { edit: profile }];
  const api = { write: () => assert.fail("should not reach write") };
  definition.fields.push({ key: "lit", default: { int: 2 } });
  await assert.rejects(author.writeDrafts(api, drafts, []), /Forest\.volume-type.*lit/);
  definition.fields.pop();
  group.fields.push({ key: "unknown", source: { constant: { float: 0 } }, enabled: false });
  await assert.rejects(author.writeDrafts(api, drafts, []), /Rain\.volume.*unknown/);
  group.fields = [];
  definition.fields.push({ key: "texture", default: { resource: "bad" } });
  await assert.rejects(author.writeDrafts(api, drafts, []), /texture/);
});

test("a breaking change is reported, then a corrected definition and profile form one explicit repair", async () => {
  const { type, definition, profile, group } = forest();
  delete profile.create;
  delete type.create;
  group.fields = [{ key: "lit", enabled: false, source: { constant: { bool: false } } }];
  const saved = { [uid]: structuredClone(type), [rain]: structuredClone(profile) };
  const refs = [{ asset: rain, path: profile.path, group: group.id, field: "lit", entity: null, declaration: null, target: null }];
  const transactions = [];
  const api = {
    request: async ({ uid }) => saved[uid],
    write: async change => {
      if (!change.repair) return { needs_repair: true, references: refs };
      transactions.push(change);
      return { needs_repair: false, references: refs };
    },
  };
  definition.fields[1].key = "enabled";
  const drafts = [{ edit: type, original: saved[uid] }];
  assert.deepEqual((await author.writeDrafts(api, drafts, [])).references, refs);
  assert.deepEqual(transactions, []);
  group.fields[0].key = "enabled";
  drafts.push({ edit: profile, original: saved[rain] });
  await author.writeDrafts(api, drafts, [], { repair: true });
  assert.equal(transactions.length, 1);
  assert.deepEqual(transactions[0].edits, [type, profile]);
  assert.equal(transactions[0].edits[1].source.profile.groups[0].fields[0].source.constant.bool, false);
  saved[uid] = type;
  await assert.rejects(author.writeDrafts(api, drafts, [], { repair: true }), /Forest.*已变更/);
  assert.equal(transactions.length, 1);
});

test("weather sends the whole vector, with no local interpolation or implicit clock reset", () => {
  assert.deepEqual(author.weatherInput([["sun", 3], ["rain", 1]], 0), { weights: { sun: 3, rain: 1 }, seconds: 0 });
  assert.deepEqual(author.weatherInput([["rain", 0]], 2), { weights: { rain: 0 }, seconds: 2 });
  for (const rows of [[["", 0]], [["sun", -1]], [["rain", Infinity]], [["sun", 0], ["sun", 2]]])
    assert.throws(() => author.weatherInput(rows, 0));
  assert.throws(() => author.weatherInput([], -1));
});

test("preview advances only the active editing instance, scene initial settings require an explicit root edit", () => {
  const edit = { world: 1, instance: 8, active: true, play: false, views: [], map: uid };
  const play = { ...edit, play: true, world: 4, instance: 9 };
  const state = { world: 1, instance: 8, hour: 23.5, speed: -3600, weights: { rain: 1 }, paused: false };
  assert.equal(author.previewStep(play, 8, 0.5), undefined);
  assert.equal(author.previewStep({ ...edit, active: false }, 8, 0.5), undefined);
  assert.equal(author.previewStep(edit, 7, 0.5), undefined);
  assert.deepEqual(author.previewStep(edit, 8, 0.5), { step: 0.5 });
  const change = author.initialEnvironment([12], state, "sun", true);
  assert.throws(() => author.initialEnvironment([12, 3], state, "sun", false));
  state.weights.rain = 0;
  assert.deepEqual(change, { path: [12], components: { "falx.environment_settings": {
    hour: 23.5, speed: -3600, paused: true, default_weather: "sun", weights: { rain: 1 },
  } } });
});

test("trace rows preserve independent weather branches, candidate order, inherited steps and platform limits", () => {
  const candidates = ["base", "forest", "cave"].map((source, i) =>
    ({ source, path: [i + 1], priority: i, distance: i, weight: i ? 0.5 : 1, local: i > 0, entity: String(i) }));
  const steps = candidates.map(c => ({ source: c.source, weight: c.weight, profile: rain, origin: "Default", outcome: "Applied" }));
  const field = { baseline: { float: 0 }, contributed: true, overrides: [], value: { float: 0.0055 }, final: { float: 0 },
    branches: {
      sun: { weight: 0.75, value: { float: 0.003 }, unrounded_int: null, steps: [steps[0], { ...steps[1], outcome: "Inherited" }, steps[2]] },
      rain: { weight: 0.25, value: { float: 0.013 }, unrounded_int: null, steps: [steps[0], { ...steps[1], origin: "Variant" }, steps[2]] },
    } };
  const rows = author.weatherBranches(field, candidates);
  assert.equal(rows[0].steps[1].candidate.path[0], 2);
  assert.equal(rows[0].steps[1].outcome, "Inherited");
  assert.equal(rows[1].steps[1].origin, "Variant");
  assert.deepEqual(rows.map(b => [b.weather, b.weight, b.value.float, b.steps[2].candidate.priority]),
    [["sun", 0.75, 0.003, 2], ["rain", 0.25, 0.013, 2]]);
  assert.equal(author.valueText(field.final), "0");
  assert.equal(author.valueText(field.value), "0.0055");
});

test("debugger uses typed paths and lossless live handles, cancels sampling on close", t => {
  assert.deepEqual(author.entityTarget("2/9"), { kind: "entity", path: [2, 9] });
  assert.deepEqual(author.entityTarget("@18446744073709551000"), { kind: "live", entity: "18446744073709551000" });
  assert.throws(() => author.entityTarget("0/2"));
  t.mock.timers.enable({ apis: ["setInterval"] });
  let samples = 0;
  const stop = author.watchVolume(() => samples++, 250);
  t.mock.timers.tick(500);
  assert.equal(samples, 3);
  stop();
  t.mock.timers.tick(1000);
  assert.equal(samples, 3);
});

test("isVolumeFieldVisible hides custom_post overrides and disabled post subfields unless toggled or searched", () => {
  const customDef = {
    key: { native: "engine.post_custom" },
    version: 1,
    fields: [
      { key: "material", default: { resource: "" }, semantic: "post_material" },
      { key: "weight", default: { float: 0 }, min: 0, max: 1 },
      { key: "tint_override", default: { bool: false } },
      { key: "tint", default: { color: [1, 1, 1] } },
      { key: "intensity_override", default: { bool: false } },
      { key: "intensity", default: { float: 1 } },
    ],
  };
  const groupOff = { id: "custom_post", type_key: customDef.key, version: 1, fields: [] };
  assert.equal(author.inferVolumeResourceKind(customDef.fields[0]), "Material");
  assert.equal(author.isVolumeFieldVisible(customDef.fields[3], customDef, groupOff, ""), false);
  assert.equal(author.isVolumeFieldVisible(customDef.fields[5], customDef, groupOff, ""), false);
  assert.equal(author.isVolumeFieldVisible(customDef.fields[3], customDef, groupOff, "tint"), true);

  const groupOn = {
    ...groupOff,
    fields: [{ key: "tint_override", enabled: true, source: { constant: { bool: true } } }],
  };
  assert.equal(author.isVolumeFieldVisible(customDef.fields[3], customDef, groupOn, ""), true);
  assert.equal(author.isVolumeFieldVisible(customDef.fields[5], customDef, groupOn, ""), false);

  const fogDef = {
    key: { native: "engine.post_fog" },
    version: 1,
    fields: [
      { key: "fog", default: { bool: false } },
      { key: "fog_density", default: { float: 0.01 } },
    ],
  };
  const fogDisabled = {
    id: "fog",
    type_key: fogDef.key,
    version: 1,
    fields: [{ key: "fog", enabled: true, source: { constant: { bool: false } } }],
  };
  assert.equal(author.isVolumeFieldVisible(fogDef.fields[1], fogDef, fogDisabled, ""), false);
  assert.equal(author.isVolumeFieldVisible(fogDef.fields[1], fogDef, fogDisabled, "density"), true);
});
