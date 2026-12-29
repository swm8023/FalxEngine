# 动画 P1 与 P1.5 开发进度

```mermaid
flowchart TD
  T01["T01 资产与编译产物兼容 [pending]"] --> M
  T02["T02 IK 约束制作与可视化 [pending]"] --> M
  T03["T03 二维方向混合与层级状态机 [pending]"] --> M
  T04["T04 多片段动作播放与时间线 [pending]"] --> M
  T05["T05 渲染性能与长期稳定性 [pending]"] --> M
  T06["T06 可视化状态图与子图复用 [pending]"] --> M
  T07["T07 长预览稳定性与依赖生命周期 [pending]"] --> M
  T08["T08 Starfall 实战握持和足部接地 [pending]"] --> M
  T09["T09 公共双角色验收场景 [pending]"] --> M
  M["主会话整合图源、蒙太奇制作、步内挂点与姿态回看"] --> V["Release、双端工作台、场景和性能验收"]
```

同一 main 工作树。先固定共享接口，各票独立写入，主会话统一执行 Cargo 和浏览器验证。
