type Vec = [number, number, number];
export interface Cursor { world: number; instance: number; version: string; sequence: number }
export interface LiveRow {
  entity: string; path: number[] | null; parent: string | null; name: string; order: number;
  visible?: boolean; level?: boolean; source_parent?: number | null;
}
export interface IndexRow {
  id: number; parent: number | null; order: number; name: string; cell: string | null;
  bounds: [Vec, Vec];
}
export interface Page { cursor: Cursor; rows: LiveRow[]; removed: string[]; deleted?: number[]; snapshot: boolean }
export interface TreeNode {
  key: string; name: string; order: number; parent: string; live?: LiveRow;
  bounds?: [Vec, Vec]; cell?: string | null;
}
const identity = (row: LiveRow) => row.path?.length ? row.path.join("/") : "@" + row.entity;
const collator = new Intl.Collator("en", { numeric: true });
const compare = (a: TreeNode, b: TreeNode) => a.order - b.order || collator.compare(a.key, b.key);

// A structural change invalidates the sibling group and its ancestors only.
// Prefix sums let a window skip expanded branches without walking their leaves.
interface Group { rows: TreeNode[]; ends: number[]; sorted: boolean; dirty: boolean }

// Index and resident rows have different lifetimes. Only live handles are used for Selected.
export class WorldHierarchy {
  cursor: Cursor | null = null;
  world = 0;
  private source = new Map<string, IndexRow>();
  private deleted = new Set<string>();
  private handles = new Map<string, string>();
  private nodes = new Map<string, TreeNode>();
  private children = new Map<string, Group>();
  private collapsed = new Set<string>();
  private selection = new Map<number, string>();
  private indexVersion = "";

  private query = "";
  get size() { return this.nodes.size; }
  hasSelection(world: number) { return !!this.selection.get(world); }
  get selected() { return this.nodes.get(this.selection.get(this.world) ?? ""); }
  get(key: string) { return this.nodes.get(key); }
  get indexed() { return this.indexVersion === this.cursor?.version; }
  select(key: string, world = this.world) { this.selection.set(world, key); }
  subscribe(world: number) {
    this.world = world;
    this.cursor = null;
    this.indexVersion = "";
    this.source.clear();
    this.deleted.clear();
    this.nodes.clear();
    this.children.clear();
    this.handles.clear();
  }
  unsubscribe() { this.subscribe(0); }
  index(version: string, rows: IndexRow[]) {
    if (this.world !== 1 || version !== this.cursor?.version) return;
    this.indexVersion = version;
    for (const row of rows) this.source.set(String(row.id), row);
    for (const key of this.source.keys()) this.update(key, this.nodes.get(key)?.live);
  }
  private invalidate(parent: string) {
    // A delta may reverse an edge before both endpoint rows have arrived.
    const seen = new Set<string>();
    while (!seen.has(parent)) {
      seen.add(parent);
      const group = this.children.get(parent);
      if (group) group.dirty = true;
      const ancestor = this.nodes.get(parent);
      if (!ancestor) break;
      parent = ancestor.parent;
    }
  }
  private update(key: string, live?: LiveRow) {
    const old = this.nodes.get(key);
    const src = this.deleted.has(key) ? undefined : this.source.get(key);
    const sourceParent = live?.source_parent !== undefined ? live.source_parent : src?.parent;
    const parent = (live?.parent && this.handles.get(live.parent)) ??
      (sourceParent && !key.includes("/") ? String(sourceParent) :
        key.includes("/") ? key.slice(0, key.lastIndexOf("/")) : "");
    const order = live?.order ?? src?.order ?? 0;
    const name = live?.name ?? src?.name ?? key;
    if (old && (live || src) && old.parent === parent && old.order === order) {
      if (this.query && old.name !== name) this.invalidate(parent);
      Object.assign(old, { name, live, bounds: src?.bounds, cell: src?.cell });
      return;
    }
    if (old) {
      this.invalidate(old.parent);
      const siblings = this.children.get(old.parent)!.rows;
      siblings.splice(siblings.indexOf(old), 1);
      if (!siblings.length) this.children.delete(old.parent);
      this.nodes.delete(key);
    }
    if (!live && !src) return;
    const node = { key, live, name, order, parent, bounds: src?.bounds, cell: src?.cell };
    this.nodes.set(key, node);
    const group: Group = this.children.get(parent) ?? { rows:[], ends:[], sorted:false, dirty:true };
    group.rows.push(node);
    group.sorted = false;
    this.children.set(parent, group);
    this.invalidate(parent);
  }
  apply(page: Page) {
    const { cursor: c, snapshot, rows, removed } = page;
    const prev = this.cursor;
    if (c.world !== this.world || (prev && c.instance < prev.instance)) return false;
    if (prev && c.instance === prev.instance && c.sequence < prev.sequence) return false;
    if (!snapshot && (!prev || prev.instance !== c.instance || prev.version !== c.version ||
        c.sequence !== prev.sequence + Number(!!(rows.length || removed.length)))) {
      this.cursor = null;
      return false;
    }
    if (snapshot) {
      if (prev && prev.instance !== c.instance && this.world === 4) this.selection.delete(4);
      this.subscribe(this.world);
    }
    this.cursor = c;
    for (const id of page.deleted ?? []) {
      const key = String(id);
      this.deleted.add(key);
      this.update(key);
    }
    for (const id of removed) {
      const key = this.handles.get(id);
      if (key && this.nodes.get(key)?.live?.entity === id) this.update(key);
      this.handles.delete(id);
    }
    for (const row of rows) this.handles.set(row.entity, identity(row));
    for (const row of rows) {
      const key = identity(row);
      this.deleted.delete(key);
      this.update(key, row);
    }
    return snapshot || rows.length > 0 || removed.length > 0;
  }
  expanded(key: string) { return !this.collapsed.has(key); }
  hasChildren(key: string) { return this.children.has(key); }
  toggle(key: string) {
    if (!this.collapsed.delete(key)) this.collapsed.add(key);
    this.invalidate(this.nodes.get(key)?.parent ?? "");
  }
  private measure(key: string): number {
    const group = this.children.get(key);
    if (!group || (!this.query && !this.expanded(key))) return 0;
    if (group.dirty) {
      if (!group.sorted) group.rows.sort(compare);
      group.sorted = true;
      group.dirty = false;
      let total = 0;
      group.ends = group.rows.map(node => {
        if (!this.query || node.name.toLowerCase().includes(this.query)) total++;
        total += this.measure(node.key);
        return total;
      });
    }
    return group.ends.at(-1) ?? 0;
  }
  count(search = "") {
    const query = search.trim().toLowerCase();
    if (query !== this.query) {
      this.query = query;
      for (const group of this.children.values()) group.dirty = true;
    }
    return this.measure("");
  }
  window(start: number, size: number, search = "") {
    this.count(search);
    const result: { node: TreeNode; depth: number }[] = [];
    const visit = (key: string, depth: number, base: number) => {
      const group = this.children.get(key);
      if (!group || (!this.query && !this.expanded(key))) return;
      let lo = 0, hi = group.ends.length;
      while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (base + group.ends[mid] <= start) lo = mid + 1;
        else hi = mid;
      }
      for (let i = lo; i < group.rows.length && result.length < size; i++) {
        const node = group.rows[i];
        let pos = base + (group.ends[i-1] ?? 0);
        if (!this.query || node.name.toLowerCase().includes(this.query)) {
          if (pos >= start) result.push({node, depth});
          pos++;
        }
        if (base + group.ends[i] > pos) visit(node.key, depth + 1, pos);
      }
    };
    visit("", 0, 0);
    return result;
  }
}

export function focusPose([min, max]: [Vec, Vec], eye: Vec, look: Vec) {
  const target = min.map((v,i) => (v + max[i]) / 2) as Vec;
  const delta = eye.map((v,i) => v - look[i]);
  const distance = Math.max(3, Math.hypot(...min.map((v,i) => max[i] - v)) * 1.5);
  if (!Math.hypot(...delta)) delta[2] = 1;
  return { eye: target.map((v,i) => v + distance * delta[i] / Math.hypot(...delta)), target };
}
