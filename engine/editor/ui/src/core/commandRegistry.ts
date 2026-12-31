export interface CommandDescriptor {
  id: string;
  label: string;
  category?: string;
  keywords?: string[];
  shortcut?: string;
  icon?: string;
  when?: () => boolean;
  disabled?: () => boolean;
  run: () => unknown;
}

type Listener = () => void;

class CommandRegistryImpl {
  private readonly commands = new Map<string, CommandDescriptor>();
  private readonly listeners = new Set<Listener>();

  private notify(): void {
    for (const listener of this.listeners) listener();
  }

  register(cmd: CommandDescriptor): () => void {
    this.commands.set(cmd.id, cmd);
    this.notify();
    return () => {
      if (this.commands.get(cmd.id) === cmd) {
        this.commands.delete(cmd.id);
        this.notify();
      }
    };
  }

  unregister(id: string): void {
    if (this.commands.delete(id)) this.notify();
  }

  get(id: string): CommandDescriptor | undefined {
    return this.commands.get(id);
  }

  execute(id: string): boolean {
    const cmd = this.commands.get(id);
    if (!cmd) return false;
    if (cmd.when && !cmd.when()) return false;
    if (cmd.disabled && cmd.disabled()) return false;
    void cmd.run();
    return true;
  }

  list(): CommandDescriptor[] {
    return Array.from(this.commands.values()).filter((cmd) => !cmd.when || cmd.when());
  }

  search(query: string): CommandDescriptor[] {
    const trimmed = query.trim().toLowerCase();
    const available = this.list();
    if (!trimmed) return available;
    const tokens = trimmed.split(/\s+/).filter(Boolean);

    const scored: Array<{ cmd: CommandDescriptor; score: number }> = [];
    for (const cmd of available) {
      const label = cmd.label.toLowerCase();
      const category = (cmd.category ?? "").toLowerCase();
      const id = cmd.id.toLowerCase();
      const shortcut = (cmd.shortcut ?? "").toLowerCase();
      const haystack = [label, category, id, shortcut, ...(cmd.keywords ?? []).map((k) => k.toLowerCase())].join(" ");
      if (!tokens.every((t) => haystack.includes(t))) continue;

      let score = 0;
      if (label === trimmed) score += 100;
      else if (label.startsWith(trimmed)) score += 60;
      else if (label.includes(trimmed)) score += 35;
      if (category.includes(trimmed)) score += 15;
      if (id.includes(trimmed)) score += 10;
      scored.push({ cmd, score });
    }

    scored.sort((a, b) => b.score - a.score || a.cmd.label.localeCompare(b.cmd.label, "zh-CN"));
    return scored.map((s) => s.cmd);
  }

  subscribe(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
}

export const commandRegistry = new CommandRegistryImpl();
