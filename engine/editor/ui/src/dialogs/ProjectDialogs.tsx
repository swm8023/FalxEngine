import React, { useState } from "react";
import { useEditorStore } from "@/core/editorStore";
import { useConsoleStore } from "@/core/consoleStore";
import { thumbnailPipeline } from "@/core/thumbnailPipeline";

export const ProjectDialogs: React.FC = () => {
  const {
    bridge,
    newProjectDialogOpen,
    httpDialogOpen,
    setNewProjectDialogOpen,
    setHttpDialogOpen,
    resetForNewProject,
  } = useEditorStore();
  const pushLog = useConsoleStore((s) => s.push);

  const [newName, setNewName] = useState("MyGame");
  const [httpUrl, setHttpUrl] = useState("");
  const [httpWritable, setHttpWritable] = useState(false);
  const [httpCreds, setHttpCreds] = useState(false);

  return (
    <>
      {newProjectDialogOpen && (
        <div className="modal-backdrop" onMouseDown={() => setNewProjectDialogOpen(false)}>
          <form
            id="new-dialog"
            className="modal-card"
            onMouseDown={(e) => e.stopPropagation()}
            onSubmit={async (ev) => {
              ev.preventDefault();
              setNewProjectDialogOpen(false);
              if (!bridge) return;
              try {
                await bridge.newProject(newName.trim() || "MyGame");
                thumbnailPipeline.resetForProject();
                resetForNewProject();
                pushLog("已新建目录工程", "info");
              } catch (err) {
                pushLog((err as Error).message, "error");
              }
            }}
          >
            <h2>新建目录工程</h2>
            <label className="modal-field">
              工程名称
              <input
                id="new-name"
                type="text"
                maxLength={80}
                required
                autoFocus
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
              />
            </label>
            <div className="modal-actions">
              <button type="button" className="btn" value="cancel" onClick={() => setNewProjectDialogOpen(false)}>
                取消
              </button>
              <button type="submit" className="btn primary" value="create">
                创建
              </button>
            </div>
          </form>
        </div>
      )}

      {httpDialogOpen && (
        <div className="modal-backdrop" onMouseDown={() => setHttpDialogOpen(false)}>
          <form
            id="http-dialog"
            className="modal-card"
            onMouseDown={(e) => e.stopPropagation()}
            onSubmit={async (ev) => {
              ev.preventDefault();
              setHttpDialogOpen(false);
              if (!bridge) return;
              try {
                await bridge.openHttpDirectory(httpUrl, {
                  writable: httpWritable,
                  credentials: httpCreds ? "include" : "same-origin",
                });
                thumbnailPipeline.resetForProject();
                resetForNewProject();
                pushLog("已打开 HTTP 目录工程", "info");
              } catch (err) {
                pushLog((err as Error).message, "error");
              }
            }}
          >
            <h2>打开 HTTP 目录工程</h2>
            <label className="modal-field">
              工程目录 URL
              <input
                id="http-url"
                type="url"
                placeholder="https://example.com/my-game/"
                required
                autoFocus
                value={httpUrl}
                onChange={(e) => setHttpUrl(e.target.value)}
              />
            </label>
            <label className="modal-check">
              <input
                id="http-writable"
                type="checkbox"
                checked={httpWritable}
                onChange={(e) => setHttpWritable(e.target.checked)}
              />
              服务支持单文件 PUT 与条件写入
            </label>
            <label className="modal-check">
              <input
                id="http-credentials"
                type="checkbox"
                checked={httpCreds}
                onChange={(e) => setHttpCreds(e.target.checked)}
              />
              携带跨域登录凭据
            </label>
            <div className="modal-actions">
              <button type="button" className="btn" value="cancel" onClick={() => setHttpDialogOpen(false)}>
                取消
              </button>
              <button type="submit" className="btn primary" value="open">
                打开
              </button>
            </div>
          </form>
        </div>
      )}
    </>
  );
};
