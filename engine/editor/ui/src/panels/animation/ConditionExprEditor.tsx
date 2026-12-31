import React from "react";
import { Icon } from "@/components/Icon";
import { asValue, valueKind, type Value, type ValueKind } from "@/core/animationGraph";
import {
  TRANSITION_CURVES,
  type CompareOp,
  type Expr,
  type Operand,
  type TransitionCurve,
  type V2Parameter,
} from "@/core/animationGraphV2";
import { TypedValue } from "./Fields";

export const TRANSITION_CURVE_LABELS: Record<TransitionCurve, string> = {
  linear: "线性 (Linear)",
  ease_in_out: "缓入缓出 (EaseInOut)",
  cubic: "三次曲线 (Cubic)",
  hermite: "五次平滑 (Hermite)",
  inertialize: "惯性化瞬切 (Inertialize)",
};

export type TransitionCurveSelectProps = {
  value: TransitionCurve | undefined;
  onChange: (next: TransitionCurve) => void;
  disabled?: boolean;
  label?: string;
  ariaLabel?: string;
};

export function TransitionCurveSelect({
  value,
  onChange,
  disabled,
  label = "过渡曲线",
  ariaLabel,
}: TransitionCurveSelectProps) {
  const current: TransitionCurve =
    value && TRANSITION_CURVES.includes(value) ? value : "linear";
  const select = (
    <select
      aria-label={ariaLabel ?? (label || "过渡曲线")}
      value={current}
      disabled={disabled}
      onChange={(e) => onChange(e.target.value as TransitionCurve)}
    >
      {TRANSITION_CURVES.map((curve) => (
        <option key={curve} value={curve}>
          {TRANSITION_CURVE_LABELS[curve]}
        </option>
      ))}
    </select>
  );
  if (!label) return select;
  return (
    <label className="ag-field">
      {label}
      {select}
    </label>
  );
}

export type ConditionExprEditorProps = {
  expr: Expr | null | undefined;
  parameters: readonly V2Parameter[];
  readOnly?: boolean;
  onChange: (next: Expr | null) => void;
};

const COMPARE_OPS: readonly { op: CompareOp; label: string }[] = [
  { op: "eq", label: "==" },
  { op: "ne", label: "!=" },
  { op: "lt", label: "<" },
  { op: "le", label: "<=" },
  { op: "gt", label: ">" },
  { op: "ge", label: ">=" },
];

const MAX_VISUAL_DEPTH = 12;

function defaultConstForKind(kind: ValueKind): Value {
  return asValue(kind, kind === "bool" || kind === "trigger" ? 1 : 0);
}

function makeDefaultCompare(parameters: readonly V2Parameter[]): Extract<Expr, { kind: "compare" }> {
  const first = parameters[0];
  if (!first) {
    return {
      kind: "compare",
      lhs: { kind: "remaining_ratio" },
      op: "le",
      rhs: { kind: "const", value: { float: 0.1 } },
    };
  }
  const kind = valueKind(first.default);
  return {
    kind: "compare",
    lhs: { kind: "param", name: first.name },
    op: "eq",
    rhs: { kind: "const", value: defaultConstForKind(kind) },
  };
}

function resolveOperandKind(
  operand: Operand,
  parameters: readonly V2Parameter[],
): ValueKind | null {
  switch (operand.kind) {
    case "remaining_time":
    case "remaining_ratio":
      return "float";
    case "const":
      return valueKind(operand.value);
    case "param": {
      const param = parameters.find((p) => p.name === operand.name);
      return param ? valueKind(param.default) : null;
    }
  }
}

function operandKey(operand: Operand): string {
  switch (operand.kind) {
    case "param":
      return `param:${operand.name}`;
    case "remaining_time":
      return "remaining_time";
    case "remaining_ratio":
      return "remaining_ratio";
    case "const":
      return "const";
  }
}

function parseOperandKey(key: string, fallbackKind: ValueKind): Operand {
  if (key === "remaining_time") return { kind: "remaining_time" };
  if (key === "remaining_ratio") return { kind: "remaining_ratio" };
  if (key === "const") return { kind: "const", value: defaultConstForKind(fallbackKind) };
  if (key.startsWith("param:")) return { kind: "param", name: key.slice("param:".length) };
  return { kind: "const", value: defaultConstForKind(fallbackKind) };
}

function TriggerBadge({ param }: { param: V2Parameter }) {
  if (!("trigger" in param.default)) return null;
  const auto = !!param.auto_reset;
  return (
    <span
      title={
        auto
          ? "触发器已启用自动重置（auto_reset）：每帧末尾自动清除"
          : "触发器仅在被转移条件消费后重置"
      }
      style={{
        display: "inline-flex",
        alignItems: "center",
        gap: "var(--space-1)",
        padding: "0 var(--space-2)",
        height: "var(--h-compact)",
        borderRadius: "var(--radius-pill)",
        fontSize: "var(--text-2xs)",
        fontFamily: "var(--font-ui)",
        whiteSpace: "nowrap",
        background: auto ? "var(--info-soft)" : "var(--warn-soft)",
        border: `1px solid ${auto ? "var(--info-border)" : "var(--warn-border)"}`,
        color: auto ? "var(--info-text)" : "var(--warn-text)",
      }}
    >
      {auto ? "自动重置" : "触发器"}
    </span>
  );
}

type CompareRowProps = {
  expr: Extract<Expr, { kind: "compare" }>;
  parameters: readonly V2Parameter[];
  readOnly: boolean;
  onUpdate: (next: Expr) => void;
  onRemove: () => void;
};

function CompareRow({ expr, parameters, readOnly, onUpdate, onRemove }: CompareRowProps) {
  const lhsName = expr.lhs.kind === "param" ? expr.lhs.name : undefined;
  const lhsParam = lhsName !== undefined ? parameters.find((p) => p.name === lhsName) : undefined;
  const lhsMissing = expr.lhs.kind === "param" && !lhsParam;
  const rhsName = expr.rhs.kind === "param" ? expr.rhs.name : undefined;
  const rhsParam = rhsName !== undefined ? parameters.find((p) => p.name === rhsName) : undefined;
  const rhsMissing = expr.rhs.kind === "param" && !rhsParam;

  const lhsKind: ValueKind =
    resolveOperandKind(expr.lhs, parameters) ??
    resolveOperandKind(expr.rhs, parameters) ??
    "float";
  const equalityOnly = lhsKind === "bool" || lhsKind === "trigger";
  const allowedOps = equalityOnly ? COMPARE_OPS.slice(0, 2) : COMPARE_OPS;
  const effectiveOp: CompareOp =
    equalityOnly && expr.op !== "eq" && expr.op !== "ne" ? "eq" : expr.op;

  const compatibleParams = parameters.filter((p) => valueKind(p.default) === lhsKind);
  const canPickRhsOperand = compatibleParams.length > 0 || lhsKind === "float";

  const changeLhs = (key: string) => {
    if (readOnly) return;
    const nextLhs = parseOperandKey(key, lhsKind);
    const nextKind = resolveOperandKind(nextLhs, parameters) ?? lhsKind;
    const nextEqualityOnly = nextKind === "bool" || nextKind === "trigger";
    const nextOp: CompareOp =
      nextEqualityOnly && expr.op !== "eq" && expr.op !== "ne" ? "eq" : expr.op;
    const currentRhsKind = resolveOperandKind(expr.rhs, parameters);
    const nextRhs: Operand =
      currentRhsKind === nextKind
        ? expr.rhs
        : { kind: "const", value: defaultConstForKind(nextKind) };
    onUpdate({ kind: "compare", lhs: nextLhs, op: nextOp, rhs: nextRhs });
  };

  const changeRhsMode = (key: string) => {
    if (readOnly) return;
    const nextRhs = parseOperandKey(key, lhsKind);
    onUpdate({ ...expr, op: effectiveOp, rhs: nextRhs });
  };

  return (
    <div
      className="ag-row"
      data-expr-kind="compare"
      style={{
        padding: "var(--space-2) var(--space-3)",
        borderRadius: "var(--radius-sm)",
        background: "var(--surface-1)",
        border: "1px solid var(--border-subtle)",
        gap: "var(--space-2)",
      }}
    >
      <select
        aria-label="条件左操作数"
        aria-invalid={lhsMissing}
        value={operandKey(expr.lhs)}
        disabled={readOnly}
        onChange={(e) => changeLhs(e.target.value)}
        style={{ flex: "1 1 108px" }}
      >
        {lhsMissing && expr.lhs.kind === "param" && (
          <option value={`param:${expr.lhs.name}`} disabled>
            缺失 · {expr.lhs.name}
          </option>
        )}
        {expr.lhs.kind === "const" && <option value="const">常量（左值）</option>}
        {parameters.length > 0 && (
          <optgroup label="参数">
            {parameters.map((p) => (
              <option key={p.name} value={`param:${p.name}`}>
                {p.name}
              </option>
            ))}
          </optgroup>
        )}
        <optgroup label="状态计时">
          <option value="remaining_time">剩余秒数 (RemainingTime)</option>
          <option value="remaining_ratio">剩余比例 (RemainingRatio)</option>
        </optgroup>
      </select>

      {expr.lhs.kind === "const" && (
        <TypedValue
          label="左值"
          value={expr.lhs.value}
          change={(value) => {
            if (!readOnly) onUpdate({ ...expr, op: effectiveOp, lhs: { kind: "const", value } });
          }}
        />
      )}

      {lhsParam && <TriggerBadge param={lhsParam} />}

      <select
        aria-label="比较运算符"
        value={effectiveOp}
        disabled={readOnly}
        onChange={(e) =>
          onUpdate({ ...expr, op: e.target.value as CompareOp })
        }
        style={{ width: "62px", flex: "0 0 auto", fontFamily: "var(--font-mono)" }}
      >
        {allowedOps.map(({ op, label }) => (
          <option key={op} value={op}>
            {label}
          </option>
        ))}
      </select>

      {canPickRhsOperand && (
        <select
          aria-label="右操作数来源"
          aria-invalid={rhsMissing}
          value={operandKey(expr.rhs)}
          disabled={readOnly}
          onChange={(e) => changeRhsMode(e.target.value)}
          style={{ flex: "0 1 102px" }}
        >
          <option value="const">常量</option>
          {rhsMissing && expr.rhs.kind === "param" && (
            <option value={`param:${expr.rhs.name}`} disabled>
              缺失 · {expr.rhs.name}
            </option>
          )}
          {compatibleParams.length > 0 && (
            <optgroup label="参数">
              {compatibleParams.map((p) => (
                <option key={p.name} value={`param:${p.name}`}>
                  {p.name}
                </option>
              ))}
            </optgroup>
          )}
          {lhsKind === "float" && (
            <optgroup label="状态计时">
              <option value="remaining_time">剩余秒数</option>
              <option value="remaining_ratio">剩余比例</option>
            </optgroup>
          )}
        </select>
      )}

      {expr.rhs.kind === "const" && (
        <TypedValue
          label="值"
          value={expr.rhs.value}
          change={(value) => {
            if (!readOnly) onUpdate({ ...expr, op: effectiveOp, rhs: { kind: "const", value } });
          }}
        />
      )}

      {rhsParam && <TriggerBadge param={rhsParam} />}

      <button
        type="button"
        disabled={readOnly}
        title="用 NOT (非) 包裹此条件"
        aria-label="取反此条件"
        onClick={() => onUpdate({ kind: "not", item: expr })}
      >
        !
      </button>
      <button
        type="button"
        className="ag-remove"
        disabled={readOnly}
        title="删除条件"
        aria-label="删除条件"
        onClick={onRemove}
      >
        ×
      </button>
    </div>
  );
}

type ExprNodeProps = {
  expr: Expr;
  parameters: readonly V2Parameter[];
  readOnly: boolean;
  depth: number;
  onUpdate: (next: Expr) => void;
  onRemove: () => void;
};

function ExprNode({ expr, parameters, readOnly, depth, onUpdate, onRemove }: ExprNodeProps) {
  const canNest = depth < MAX_VISUAL_DEPTH;

  if (expr.kind === "compare") {
    return (
      <CompareRow
        expr={expr}
        parameters={parameters}
        readOnly={readOnly}
        onUpdate={onUpdate}
        onRemove={onRemove}
      />
    );
  }

  if (expr.kind === "not") {
    return (
      <div
        data-expr-kind="not"
        style={{
          display: "flex",
          flexDirection: "column",
          gap: "var(--space-2)",
          padding: "var(--space-3)",
          borderRadius: "var(--radius-sm)",
          background: depth % 2 === 0 ? "var(--surface-1)" : "var(--surface-2)",
          border: "1px solid var(--border-subtle)",
          borderLeft: "2px solid var(--danger-border)",
        }}
      >
        <div className="ag-row" style={{ gap: "var(--space-2)" }}>
          <span
            style={{
              padding: "0 var(--space-3)",
              height: "var(--h-compact)",
              display: "inline-flex",
              alignItems: "center",
              borderRadius: "var(--radius-sm)",
              background: "var(--danger-soft)",
              border: "1px solid var(--danger-border)",
              color: "var(--danger-text)",
              fontSize: "var(--text-xs)",
              fontWeight: 600,
            }}
          >
            NOT (非)
          </span>
          <span style={{ flex: 1 }} />
          <button
            type="button"
            disabled={readOnly}
            title="移除取反包装，保留内部条件"
            onClick={() => onUpdate(expr.item)}
          >
            解包
          </button>
          <button
            type="button"
            className="ag-remove"
            disabled={readOnly}
            title="删除取反节点"
            aria-label="删除取反节点"
            onClick={onRemove}
          >
            ×
          </button>
        </div>
        <ExprNode
          expr={expr.item}
          parameters={parameters}
          readOnly={readOnly}
          depth={depth + 1}
          onUpdate={(item) => onUpdate({ kind: "not", item })}
          onRemove={onRemove}
        />
      </div>
    );
  }

  const isAll = expr.kind === "all";
  const accentBorder = isAll ? "var(--accent-border)" : "var(--warn-border)";
  const badgeBg = isAll ? "var(--accent-soft)" : "var(--warn-soft)";
  const badgeColor = isAll ? "var(--accent-text)" : "var(--warn-text)";

  const updateChild = (index: number, child: Expr) => {
    const items = expr.items.map((item, i) => (i === index ? child : item));
    onUpdate({ kind: expr.kind, items });
  };

  const removeChild = (index: number) => {
    const items = expr.items.filter((_, i) => i !== index);
    onUpdate({ kind: expr.kind, items });
  };

  const appendChild = (child: Expr) => {
    onUpdate({ kind: expr.kind, items: [...expr.items, child] });
  };

  return (
    <div
      data-expr-kind={expr.kind}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--space-2)",
        padding: "var(--space-3)",
        borderRadius: "var(--radius-sm)",
        background: depth % 2 === 0 ? "var(--surface-1)" : "var(--surface-2)",
        border: "1px solid var(--border-subtle)",
        borderLeft: `2px solid ${accentBorder}`,
      }}
    >
      <div className="ag-row" style={{ gap: "var(--space-2)" }}>
        <select
          aria-label="逻辑组合方式"
          value={expr.kind}
          disabled={readOnly}
          onChange={(e) =>
            onUpdate({ kind: e.target.value as "all" | "any", items: expr.items })
          }
          style={{
            width: "auto",
            background: badgeBg,
            borderColor: accentBorder,
            color: badgeColor,
            fontWeight: 600,
          }}
        >
          <option value="all">ALL (且)</option>
          <option value="any">ANY (或)</option>
        </select>
        <small>{expr.items.length} 项</small>
        <span style={{ flex: 1 }} />
        <button
          type="button"
          disabled={readOnly}
          onClick={() => appendChild(makeDefaultCompare(parameters))}
        >
          <Icon name="plus" size="sm" />条件
        </button>
        <button
          type="button"
          disabled={readOnly || !canNest}
          title={canNest ? "添加嵌套逻辑分组" : "已达到最大可视化嵌套层数"}
          onClick={() =>
            appendChild({
              kind: isAll ? "any" : "all",
              items: [makeDefaultCompare(parameters)],
            })
          }
        >
          <Icon name="plus" size="sm" />分组
        </button>
        <button
          type="button"
          disabled={readOnly || !canNest}
          title={canNest ? "添加取反条件" : "已达到最大可视化嵌套层数"}
          onClick={() =>
            appendChild({
              kind: "not",
              item: makeDefaultCompare(parameters),
            })
          }
        >
          <Icon name="plus" size="sm" />取反
        </button>
        <button
          type="button"
          className="ag-remove"
          disabled={readOnly}
          title="删除分组"
          aria-label="删除分组"
          onClick={onRemove}
        >
          ×
        </button>
      </div>

      {expr.items.length === 0 ? (
        <p role="alert" style={{ paddingLeft: "var(--space-2)" }}>
          {isAll
            ? "空 ALL (且) 分组恒为真，请添加至少一个条件或删除此分组。"
            : "空 ANY (或) 分组恒为假，请添加至少一个条件或删除此分组。"}
        </p>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--space-2)" }}>
          {expr.items.map((item, i) => (
            <React.Fragment key={i}>
              {i > 0 && (
                <div
                  style={{
                    fontSize: "var(--text-2xs)",
                    color: badgeColor,
                    paddingLeft: "var(--space-3)",
                    letterSpacing: "0.06em",
                    userSelect: "none",
                  }}
                >
                  {isAll ? "且 (AND)" : "或 (OR)"}
                </div>
              )}
              <ExprNode
                expr={item}
                parameters={parameters}
                readOnly={readOnly}
                depth={depth + 1}
                onUpdate={(next) => updateChild(i, next)}
                onRemove={() => removeChild(i)}
              />
            </React.Fragment>
          ))}
        </div>
      )}
    </div>
  );
}

export function ConditionExprEditor({
  expr,
  parameters,
  readOnly = false,
  onChange,
}: ConditionExprEditorProps) {
  const commit = (next: Expr | null) => {
    if (!readOnly) onChange(next);
  };

  if (!expr) {
    return (
      <div
        data-testid="condition-expr-editor"
        style={{
          display: "flex",
          flexDirection: "column",
          gap: "var(--space-2)",
          padding: "var(--space-3)",
          borderRadius: "var(--radius-sm)",
          border: "1px dashed var(--border-default)",
          background: "var(--surface-0)",
        }}
      >
        <div className="ag-row" style={{ gap: "var(--space-2)" }}>
          <small style={{ flex: 1 }}>复合条件表达式（与基础条件按「且」合并）</small>
          <button
            type="button"
            disabled={readOnly}
            onClick={() => commit(makeDefaultCompare(parameters))}
          >
            <Icon name="plus" size="sm" />条件
          </button>
          <button
            type="button"
            disabled={readOnly}
            onClick={() =>
              commit({ kind: "all", items: [makeDefaultCompare(parameters)] })
            }
          >
            <Icon name="plus" size="sm" />且分组
          </button>
          <button
            type="button"
            disabled={readOnly}
            onClick={() =>
              commit({ kind: "any", items: [makeDefaultCompare(parameters)] })
            }
          >
            <Icon name="plus" size="sm" />或分组
          </button>
        </div>
      </div>
    );
  }

  return (
    <fieldset
      disabled={readOnly}
      data-testid="condition-expr-editor"
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--space-2)",
        margin: 0,
        padding: "var(--space-3)",
        borderRadius: "var(--radius-sm)",
        border: "1px solid var(--border-default)",
        background: "var(--surface-0)",
        minWidth: 0,
      }}
    >
      <div className="ag-row" style={{ gap: "var(--space-2)" }}>
        <strong style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
          复合表达式
        </strong>
        <span style={{ flex: 1 }} />
        {expr.kind !== "all" && expr.kind !== "any" && (
          <>
            <button
              type="button"
              disabled={readOnly}
              title="包裹为 ALL (且) 分组以便追加更多条件"
              onClick={() => commit({ kind: "all", items: [expr] })}
            >
              转为且分组
            </button>
            <button
              type="button"
              disabled={readOnly}
              title="包裹为 ANY (或) 分组以便追加分支条件"
              onClick={() => commit({ kind: "any", items: [expr] })}
            >
              转为或分组
            </button>
          </>
        )}
        <button
          type="button"
          disabled={readOnly}
          title="清空整个复合表达式"
          onClick={() => commit(null)}
        >
          清空
        </button>
      </div>
      <ExprNode
        expr={expr}
        parameters={parameters}
        readOnly={readOnly}
        depth={0}
        onUpdate={(next) => commit(next)}
        onRemove={() => commit(null)}
      />
    </fieldset>
  );
}
