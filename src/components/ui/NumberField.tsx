export interface NumberFieldProps {
  value: string;
  onChange: (value: string) => void;
  unit?: string;
  min?: number;
  step?: number;
  ariaLabel: string;
}

/** 数字输入：盒式输入 + 右侧单位，单位不参与指针事件。 */
export function NumberField({
  value,
  onChange,
  unit,
  min,
  step,
  ariaLabel,
}: NumberFieldProps) {
  return (
    <div className="relative">
      <input
        className="box-input"
        type="number"
        value={value}
        min={min}
        step={step}
        aria-label={ariaLabel}
        // `.box-input` 的 padding 简写在 utilities 之后，会覆盖 pr-*，这里用内联
        style={unit ? { paddingRight: 36 } : undefined}
        onChange={(event) => onChange(event.currentTarget.value)}
      />
      {unit && (
        <span className="pointer-events-none absolute right-2.5 top-1/2 -translate-y-1/2 text-micro text-text-3">
          {unit}
        </span>
      )}
    </div>
  );
}