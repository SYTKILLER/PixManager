import type { ReactNode } from "react";
import { Check } from "lucide-react";

export interface CheckboxProps {
  checked: boolean;
  onChange: (value: boolean) => void;
  /** 右侧文字，可含额外节点（如数量小字） */
  label: ReactNode;
  disabled?: boolean;
}

/** 勾选框：整行 label 可点，真实 input 用 sr-only 保留键盘与表单语义。 */
export function Checkbox({ checked, onChange, label, disabled = false }: CheckboxProps) {
  return (
    <label className="checkbox">
      <input
        type="checkbox"
        className="sr-only"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.currentTarget.checked)}
      />
      <span className="checkbox-box" aria-hidden="true">
        {checked && <Check size={12} />}
      </span>
      <span className="checkbox-label">{label}</span>
    </label>
  );
}