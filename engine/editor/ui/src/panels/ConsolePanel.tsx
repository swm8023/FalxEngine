import React, { useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { Button, Chip, EmptyState, SearchInput } from "@/components/ui";
import { useConsoleStore, type LogLevel } from "@/core/consoleStore";

export const ConsolePanel: React.FC = () => {
  const { entries, levelFilter, searchQuery, setLevelFilter, setSearchQuery, clear } =
    useConsoleStore();
  const listRef = useRef<HTMLDivElement>(null);
  const [autoScroll, setAutoScroll] = useState(true);

  const counts = useMemo(() => {
    let info = 0;
    let warn = 0;
    let error = 0;
    for (const e of entries) {
      if (e.level === "error") error++;
      else if (e.level === "warn") warn++;
      else info++;
    }
    return { all: entries.length, info, warn, error };
  }, [entries]);

  const q = searchQuery.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      entries.filter((e) => {
        if (levelFilter !== "all" && e.level !== levelFilter) return false;
        if (q && !e.message.toLowerCase().includes(q)) return false;
        return true;
      }),
    [entries, levelFilter, q]
  );

  useEffect(() => {
    if (!autoScroll) return;
    const el = listRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [filtered.length, autoScroll]);

  const handleScroll = () => {
    const el = listRef.current;
    if (!el) return;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const atBottom = distanceFromBottom <= 20;
    if (!atBottom && autoScroll) {
      setAutoScroll(false);
    } else if (atBottom && !autoScroll) {
      setAutoScroll(true);
    }
  };

  const toggleAutoScroll = () => {
    setAutoScroll((prev) => {
      const next = !prev;
      if (next && listRef.current) {
        listRef.current.scrollTop = listRef.current.scrollHeight;
      }
      return next;
    });
  };

  const hasFilter = levelFilter !== "all" || Boolean(q);

  return (
    <div id="console-panel" className="console-panel-root">
      <div className="console-bar">
        {(
          [
            ["all", "全部", counts.all],
            ["info", "Info", counts.info],
            ["warn", "Warn", counts.warn],
            ["error", "Error", counts.error],
          ] as Array<["all" | LogLevel, string, number]>
        ).map(([lvl, label, count]) => (
          <Chip
            key={lvl}
            active={levelFilter === lvl}
            count={count}
            data-level-filter={lvl}
            onClick={() => setLevelFilter(lvl)}
          >
            {label}
          </Chip>
        ))}

        <div className="console-search-box">
          <SearchInput
            aria-label="筛选日志内容"
            placeholder="筛选日志内容…"
            value={searchQuery}
            onValueChange={setSearchQuery}
          />
        </div>

        <div className="panel-header-spacer" />

        <Button
          id="console-autoscroll"
          size="sm"
          variant={autoScroll ? "ghost" : "default"}
          active={autoScroll}
          aria-pressed={autoScroll}
          title={autoScroll ? "已开启自动滚底（点击暂停，或在日志区向上滚动自动解锁）" : "自动滚底已暂停（点击跳回底部并继续跟随）"}
          onClick={toggleAutoScroll}
        >
          <Icon name={autoScroll ? "pin" : "chevronDown"} size="sm" />
          <span>{autoScroll ? "自动滚底" : "回到底部"}</span>
        </Button>

        <Button id="clear-log" size="sm" onClick={clear} disabled={entries.length === 0}>
          <Icon name="trash" size="sm" />
          <span>清空</span>
        </Button>
      </div>

      <div id="logs" ref={listRef} className="console-list" role="log" onScroll={handleScroll}>
        {filtered.length === 0 ? (
          entries.length === 0 ? (
            <EmptyState
              icon="terminal"
              title="暂无日志记录"
              description="运行时日志、资产导入回执与着色器编译诊断将显示在此处。"
            />
          ) : (
            <EmptyState
              icon="search"
              title="没有匹配的日志"
              description={
                hasFilter
                  ? `当前筛选条件下共有 ${entries.length} 条日志被隐藏。`
                  : undefined
              }
              action={
                hasFilter ? (
                  <Button
                    size="sm"
                    onClick={() => {
                      setLevelFilter("all");
                      setSearchQuery("");
                    }}
                  >
                    清除筛选
                  </Button>
                ) : undefined
              }
            />
          )
        ) : (
          filtered.map((entry) => (
            <div
              key={entry.id}
              className={`log-row ${entry.level}${entry.level === "error" ? " log-err" : ""}`}
            >
              <span className="log-time">{entry.time}</span>
              <span className="log-lvl">{entry.level}</span>
              <span className="log-msg">{entry.message}</span>
            </div>
          ))
        )}
      </div>
    </div>
  );
};
