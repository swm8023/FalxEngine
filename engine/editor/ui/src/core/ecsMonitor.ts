export interface EcsComponent {
  id: number;
  name: string;
  sparse: boolean;
  bytes: number;
}

export interface EcsFrame {
  id: number;
  /** Inclusive stage times and individual system times, both in nanoseconds. */
  stages: number[];
  systems: (number | null)[];
  mounts?: {
    mounted_cells: number;
    mounted_entities: number;
    deferred_cells: number;
    oversized_cells: number;
    elapsed_us: number;
    slowest_cell_us: number;
  } | null;
}

export interface EcsSnapshot {
  world: number;
  instance: number;
  entities: number;
  resources: number;
  components: EcsComponent[];
  archetypes: { id: number; entities: number; table: number; components: number[] }[];
  tables: { id: number; entities: number; capacity: number }[];
  systemCount: number;
  systems: string[];
  stages: string[];
  frames: EcsFrame[];
}

export function storageStats(snap: EcsSnapshot) {
  const components = snap.components.map(c => ({ ...c, entities: 0, archetypes: [] as number[] }));
  const byId = new Map(components.map(c => [c.id, c]));
  const tables = snap.tables.map(t => ({
    ...t, free: t.capacity - t.entities, archetypes: [] as number[],
    columns: [] as EcsComponent[], rowBytes: 0,
  }));
  const archetypes = snap.archetypes.map(a => {
    const types = a.components.map(id => byId.get(id)!);
    for (const c of types) {
      c.entities += a.entities;
      c.archetypes.push(a.id);
    }
    // All archetypes sharing this table have the same set of dense columns.
    const table = tables[a.table];
    if (!table.archetypes.length) {
      table.columns = types.filter(c => !c.sparse);
      table.rowBytes = table.columns.reduce((sum, c) => sum + c.bytes, 0);
    }
    table.archetypes.push(a.id);
    return { ...a, types };
  });
  const capacity = tables.reduce((sum, t) => sum + t.capacity, 0);
  return { components, tables, archetypes, capacity };
}

export function stageTotal(frame: EcsFrame): number {
  return frame.stages.reduce((sum, ns) => sum + ns, 0);
}

export function timingStats(snap: EcsSnapshot, selected: number) {
  const summarize = (name: string, order: string, system: boolean, column: number) => {
    const values = snap.frames.map(f => system ? f.systems[column] : f.stages[column]);
    const measured = values.filter((v): v is number => v != null).sort((a, b) => a - b);
    const runs = measured.length;
    const peak = measured.at(-1);
    return {
      name, order, system, runs,
      current: values[selected],
      mean: runs ? measured.reduce((sum, ns) => sum + ns, 0) / runs : undefined,
      p95: measured[Math.ceil(runs * 0.95) - 1],
      peak,
      peakIndex: peak === undefined ? -1 : values.indexOf(peak),
    };
  };
  return snap.stages.flatMap((name, i) => {
    const row = summarize(name, String(i + 1), false, i);
    if (name !== "Schedule::run") return [row];
    return [row, ...snap.systems.map((system, j) => summarize(system, `${i + 1}.${j + 1}`, true, j))];
  });
}
