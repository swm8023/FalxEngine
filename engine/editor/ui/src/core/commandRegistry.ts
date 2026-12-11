export interface CommandDescriptor {
  id: string;
  label: string;
  shortcut?: string;
  run: () => void | Promise<void>;
}

class CommandRegistryImpl {
  private readonly commands = new Map<string, CommandDescriptor>();

  register(cmd: CommandDescriptor): void {
    this.commands.set(cmd.id, cmd);
  }

  execute(id: string): void {
    const cmd = this.commands.get(id);
    if (cmd) void cmd.run();
  }

  list(): CommandDescriptor[] {
    return Array.from(this.commands.values());
  }
}

export const commandRegistry = new CommandRegistryImpl();
