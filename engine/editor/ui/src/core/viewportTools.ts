import { create } from "zustand";
import type { SceneEntity } from "./types";

export const tools = ["选择", "移动", "旋转", "缩放"];
export const views = ["透视", "顶视", "底视", "前视", "后视", "左视", "右视"];
export type PoseEdit = Pick<SceneEntity, "id" | "position" | "rotation" | "scale">;
export const useViewportTools = create(() => ({
  tool: 0,
  projection: 0,
  local: false,
  center: false,
  snap: false,
  moveStep: 0.1,
  angleStep: 15,
  scaleStep: 0.1,
  axes: true,
  grid: false,
  outline: true,
  lights: true,
  cameras: true,
  physics: false,
  clean: false,
  preview: null as PoseEdit | null,
}));
