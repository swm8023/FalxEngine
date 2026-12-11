import React, { useEffect, useRef } from "react";
import { Icon } from "@/components/Icon";
import { useConsoleStore, type LogLevel } from "@/core/consoleStore";

export const ConsolePanel: React.FC = () => {
  const { entries, levelFilter, searchQuery, setLevelFilter, setSearchQuery, clear } =
    useConsoleStore();
  const listRef = useRef<HTMLDivElement>(null);

  const q = searchQuery.trim().toLowerCase();
  const filtered = entries.filter((e) => {
    if (levelFilter !== "all" && e.level !== levelFilter) return false;
    if (q && !e.message.toLowerCase().includes(q)) return false;
    return true;
  });

  useEffect(() => {
    if (listRef.current) listRef.current.scrollTop = listRef.current.scrollHeight;
  }, [filtered.length]);

  return (
    <div id="console-panel" style={{ display: "flex", flexDirection: "column", height: "100%", minHeight: 0 }}>
      <div className="console-bar">
        {(
          [
            ["all", "全部"],
            ["info", "Info"],
            ["warn", "Warn"],
            ["error", "Error"],
          ] as Array<["all" | LogLevel, string]>
        ).map(([lvl, label]) => (
          <button
            key={lvl}
            type="button"
            className={`chip${levelFilter === lvl ? " active" : ""}`}
            onClick={() => setLevelFilter(lvl)}
          >
            {label}
          </button>
        ))}

        <div className="search-wrap" style={{ maxWidth: 220, marginLeft: 6 }}>
          <Icon name="search" size="sm" />
          <input
            type="search"
            placeholder="筛选日志内容…"
            value={searchQuery}
            onChange={(ev) => setSearchQuery(ev.target.value)}
          />
        </div>

        <div className="panel-header-spacer" />

        <button id="clear-log" type="button" className="btn xs" onClick={clear}>
          清空
        </button>
      </div>

      <div id="logs" ref={listRef} className="console-list" role="log">
        {filtered.map((entry) => (
          <div
            key={entry.id}
            className={`log-row ${entry.level}${entry.level === "error" ? " log-err" : ""}`}
          >
            <span className="log-time">{entry.time}</span>
            <span className="log-lvl">{entry.level}</span>
            <span className="log-msg">{entry.message}</span>
          </div>
        ))}
      </div>
    </div>
  );
};
