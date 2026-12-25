import { useId, type ReactNode } from "react";

interface FieldProps {
  label: string;
  hint?: ReactNode;
  error?: string | null;
  /** Gets the props that tie the control to its label and messages. */
  children: (props: { id: string; "aria-describedby"?: string; "aria-invalid"?: true }) => ReactNode;
}

/** Label, control, hint and error. Style the control with className="input". */
export function Field({ label, hint, error, children }: FieldProps) {
  const id = useId();
  const note = error || hint ? `${id}-note` : undefined;
  return (
    <div className="field">
      <label className="field-label" htmlFor={id}>{label}</label>
      {children({ id, "aria-describedby": note, "aria-invalid": error ? true : undefined })}
      {error ? <p id={note} className="field-error">{error}</p> : hint ? <div id={note} className="field-hint">{hint}</div> : null}
    </div>
  );
}

interface SwitchProps {
  label: string;
  hint?: ReactNode;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
}

/** A full-width row: text on the left, switch on the right. */
export function Switch({ label, hint, checked, onChange, disabled }: SwitchProps) {
  const id = useId();
  return (
    <div className="switch-row">
      <div className="switch-text">
        <span id={id}>{label}</span>
        {hint && <span className="field-hint">{hint}</span>}
      </div>
      <button type="button" role="switch" className="switch" aria-labelledby={id} aria-checked={checked} disabled={disabled} onClick={() => onChange(!checked)} />
    </div>
  );
}
