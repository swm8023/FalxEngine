import React, { useEffect } from "react";
import { Icon, type IconName } from "@/components/Icon";
import { Badge, Button, Modal } from "@/components/ui";
import { commandRegistry } from "@/core/commandRegistry";
import { useEditorStore } from "@/core/editorStore";
import { countEffects } from "@/core/postProcess";
import { useWorkbenchStore, type ProjectSettingsTab } from "@/core/workbenchStore";
import { RenderSettingsPanel } from "@/panels/RenderSettingsPanel";
import { TextureSettingsPanel } from "@/panels/TextureSettingsPanel";
import { WorldSettingsPanel } from "@/panels/ExtensionPanels";

const NAV_ITEMS: Array<{
  id: ProjectSettingsTab;
  label: string;
  sub: string;
  icon: IconName;
}> = [
  { id: "render", label: "渲染设置", sub: "光照路径与后处理", icon: "sliders" },
  { id: "texture", label: "贴图压缩", sub: "多平台编码与尺寸", icon: "layers" },
  { id: "world", label: "世界概览", sub: "工程信息与管线", icon: "globe" },
];

export const ProjectSettingsDialog: React.FC = () => {
  const activeTab = useWorkbenchStore((s) => s.projectSettingsTab);
  const openProjectSettings = useWorkbenchStore((s) => s.openProjectSettings);
  const closeProjectSettings = useWorkbenchStore((s) => s.closeProjectSettings);
  const postProcess = useEditorStore((s) => s.snapshot.postProcess);
  const isReadOnly = useEditorStore((s) => s.isReadOnly);

  const open = activeTab !== null;
  const activeEffects = countEffects(postProcess);

  // Prevent duplicate DOM IDs (#render-settings-panel / #texture-settings-panel) while the modal is open.
  useEffect(() => {
    if (!open) return;
    const wb = useWorkbenchStore.getState();
    if (wb.rightPanel === "render-settings" || wb.rightPanel === "texture-settings") {
      useWorkbenchStore.setState({ rightPanel: "inspector" });
    }
  }, [open]);

  const dockCurrentTab = () => {
    const tab = activeTab ?? "render";
    closeProjectSettings();
    if (tab === "render") {
      useWorkbenchStore.setState({
        focusMode: false,
        rightOpen: true,
        rightPanel: "render-settings",
        bottomMaximized: false,
      });
    } else if (tab === "texture") {
      useWorkbenchStore.setState({
        focusMode: false,
        rightOpen: true,
        rightPanel: "texture-settings",
        bottomMaximized: false,
      });
    } else {
      useWorkbenchStore.setState({
        focusMode: false,
        leftOpen: true,
        leftPanel: "world-settings",
      });
    }
  };

  return (
    <Modal
      id="project-settings-dialog"
      open={open}
      onClose={closeProjectSettings}
      title="项目设置"
      icon="settings"
      wide
      cardClassName="ps-modal-card"
      bodyClassName="ps-modal-body"
      footer={
        <>
          <span className="ps-footer-hint">
            渲染参数实时生效 · 需保存工程写入磁盘
          </span>
          <span style={{ flex: 1 }} />
          <Button variant="ghost" size="md" onClick={dockCurrentTab}>
            <Icon name="layout" size="sm" />
            <span>停靠到边栏</span>
          </Button>
          <Button
            variant="primary"
            size="md"
            disabled={isReadOnly}
            onClick={() => void commandRegistry.execute("project.save")}
          >
            <Icon name="save" size="sm" />
            <span>保存工程</span>
          </Button>
          <Button variant="default" size="md" onClick={closeProjectSettings}>
            关闭
          </Button>
        </>
      }
    >
      <div className="ps-layout">
        <nav className="ps-nav" role="tablist" aria-label="项目设置分类" aria-orientation="vertical">
          {NAV_ITEMS.map((item) => {
            const active = activeTab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                id={`ps-tab-${item.id}`}
                aria-selected={active}
                className={`ps-nav-item${active ? " active" : ""}`}
                onClick={() => openProjectSettings(item.id)}
              >
                <Icon name={item.icon} size="md" />
                <span className="ps-nav-text">
                  <span className="ps-nav-label">{item.label}</span>
                  <span className="ps-nav-sub">{item.sub}</span>
                </span>
                {item.id === "render" && activeEffects > 0 && (
                  <Badge tone="accent">{activeEffects}</Badge>
                )}
              </button>
            );
          })}
        </nav>

        <div className="ps-content" role="tabpanel">
          {activeTab === "render" && <RenderSettingsPanel embedded />}
          {activeTab === "texture" && <TextureSettingsPanel embedded />}
          {activeTab === "world" && <WorldSettingsPanel embedded />}
        </div>
      </div>
    </Modal>
  );
};
