# 角色动画 P1 任务进度表

```mermaid
flowchart TD
  T01["T01: 导入、重导入与图 Cook [running]"]
  T02["T02: 骨架绑定、混合与基础 IK [running]"]
  T03["T03: 图编译器与移动状态机 [running]"]
  T04["T04: 动作、区间和时间事件 [running]"]
  T05["T05: 蒙皮历史与动态包围盒 [running]"]
  T06["T06: 动画工作台前端 [running]"]
  T07["T07: 双编辑器编译预览与服务 [running]"]
  T08["T08: 本机 Starfall 接入 [running]"]
  T09["T09: 公共角色验收样例 [running]"]
  T01 & T02 & T03 & T04 --> P[角色 ECS 与固定步整合]
  P & T05 & T06 & T07 & T08 & T09 --> V[四端与双编辑器验收]
```

各票按 brief.md 冻结的接口独立实现。父会话整合资源、角色 ECS、根运动和求解次序，在合流后统一进行 Release 及四端验收。
