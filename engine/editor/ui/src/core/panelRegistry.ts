import type { ComponentType } from "react";
import type { IconName } from "@/components/Icon";

export type PanelRegion = "left" | "right" | "bottom";

export interface PanelDescriptor {
  id: string;
  region: PanelRegion;
  title: string;
  icon: IconName;
  order: number;
  render: ComponentType;
  badge?: () => number | string | null;
  /** Keep registered for programmatic docking (e.g. menu shortcuts/E2E) while omitting from the side rail. */
  railHidden?: boolean;
}

class PanelRegistryImpl {
  private readonly panels = new Map<string, PanelDescriptor>();

  register(descriptor: PanelDescriptor): void {
    this.panels.set(descriptor.id, descriptor);
  }

  get(id: string): PanelDescriptor | undefined {
    return this.panels.get(id);
  }

  byRegion(region: PanelRegion): PanelDescriptor[] {
    return Array.from(this.panels.values())
      .filter((p) => p.region === region)
      .sort((a, b) => a.order - b.order);
  }

  all(): PanelDescriptor[] {
    return Array.from(this.panels.values()).sort((a, b) => a.order - b.order);
  }
}

export const panelRegistry = new PanelRegistryImpl();
