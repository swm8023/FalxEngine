import {test} from "node:test";
import assert from "node:assert/strict";
import { assignSlot, materialRows, usedSlots, bindingState } from "./meshSlots.ts";

test("tower repeated draws, reordered, shared and omitted slots", () => {
  const tiers = [["10","20","10"],["20","10"],["10"],["10"]].map((slots,lod)=>({
    lod, geometry:"G"+lod, ranges:slots.map(slot=>({slot,source:lod===1&&slot==="20"?"ModelLod":"Model",
      material:slot==="10"?"stone":lod===1?"frost":"glass"})),
  }));
  assert.deepEqual(tiers.map(t=>usedSlots(t).map(s=>s.slot)),[["10","20"],["20","10"],["10"],["10"]]);
  assert.deepEqual(usedSlots(tiers[0])[0].draws,[0,2]);
  const source={mesh:"tower",cast_shadow:true,receive_shadow:true};
  const shared=assignSlot(source,"10",undefined,"copper");
  const exception=assignSlot(shared,"10",1,"steel");
  assert.deepEqual(exception.material_overrides,[{slot:"10",material:"copper"},{slot:"10",lod:1,material:"steel"}]);
  const reset=assignSlot(exception,"10",1,null);
  assert.deepEqual(reset,shared);
  assert.deepEqual(assignSlot(reset,"10",undefined,null),source);
  assert.equal(source.material_overrides,undefined);
  const view={tiers,target_lod:1,active_lod:2,prefetch_lod:0,bound_geometry:"G2",bound_materials:["stone"],visible:true};
  assert.equal(bindingState(view),"等待切档");
  assert.equal(bindingState({...view,target_lod:2}),"已就绪");
  assert.equal(bindingState({...view,target_lod:2,bound_materials:["copper"]}),"等待重绑");
  assert.equal(bindingState({...view,bound_geometry:null,visible:false}),"等待绑定");
});
test("logical model slots inherit by name, including explicit fallback and LOD-only overrides", () => {
  const model = {
    slots: [{id:"steel",default_material:"silver"}, {id:"glass",default_material:"blue"}],
    levels: [
      {geometry:"near", ranges:["steel","glass","steel"]},
      {geometry:"far", ranges:["glass"], exceptions:[{id:"glass",default_material:null}]},
    ],
  };
  const base = {mesh:"tower",cast_shadow:true,receive_shadow:true};
  assert.deepEqual(materialRows(model,base,0).map(r=>r.material), ["silver","blue"]);
  assert.deepEqual(materialRows(model,base,1).map(r=>r.material), [null]);
  const shared = assignSlot(base,"glass",undefined,"red");
  const exception = assignSlot(shared,"glass",1,"yellow");
  assert.deepEqual(materialRows(model,exception,0).map(r=>r.material), ["silver","red"]);
  assert.deepEqual(materialRows(model,exception,1).map(r=>r.material), ["yellow"]);
  assert.equal(materialRows(model,shared,1)[0].source, "继承共享");
  assert.equal(materialRows(model,exception,1)[0].source, "实体覆写");
});
