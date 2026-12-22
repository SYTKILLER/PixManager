import { Dropdown } from "./Dropdown";

export interface SelectOption {
  value: string;
  label: string;
}

export interface SelectProps {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  ariaLabel: string;
}

/** 盒式下拉选择：内部复用 Dropdown 的键盘与定位行为。 */
export function Select({ value, options, onChange, ariaLabel }: SelectProps) {
  const current = options.find((option) => option.value === value);

  return (
    <Dropdown
      variant="box"
      ariaLabel={ariaLabel}
      label={current?.label ?? ""}
      items={options.map((option) => ({ key: option.value, label: option.label }))}
      value={value}
      onChange={onChange}
    />
  );
}