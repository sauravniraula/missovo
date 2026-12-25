import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { dropToast, useShell, type LiveToast } from "../lib/shell";

/** Mounted once by App. Features show toasts with useApp's toast() and fail(). */
export function Toasts() {
  const toasts = useShell((s) => s.toasts);
  return (
    <div className="toasts" role="region" aria-label="Notifications">
      {toasts.map((toast) => <ToastRow key={toast.id} toast={toast} />)}
    </div>
  );
}

function ToastRow({ toast }: { toast: LiveToast }) {
  const [now, setNow] = useState(() => Date.now() / 1000);
  const [hold, setHold] = useState(false);
  const running = useRef(false);
  const left = toast.until === undefined ? null : Math.max(0, Math.ceil(toast.until - now));

  useEffect(() => {
    if (toast.until === undefined) {
      if (hold) return;
      const timer = window.setTimeout(() => dropToast(toast.id), toast.tone === "error" ? 9000 : 6000);
      return () => window.clearTimeout(timer);
    }
    const tick = window.setInterval(() => {
      setNow(Date.now() / 1000);
      if (Date.now() / 1000 >= toast.until!) dropToast(toast.id);
    }, 200);
    return () => window.clearInterval(tick);
  }, [toast, hold]);

  return (
    <div
      className="toast"
      role={toast.tone === "error" ? "alert" : "status"}
      onPointerEnter={() => setHold(true)}
      onPointerLeave={() => setHold(false)}
    >
      <span className="toast-text">{toast.text}</span>
      {left !== null && <span className="toast-count num" aria-hidden>{left} s</span>}
      {toast.action && (
        <button
          type="button"
          className="toast-btn"
          onClick={() => {
            if (running.current) return;
            running.current = true;
            dropToast(toast.id);
            void toast.action!.run();
          }}
        >
          {toast.action.label}
        </button>
      )}
      <button type="button" className="toast-close" aria-label="Dismiss" onClick={() => dropToast(toast.id)}>
        <X size={14} />
      </button>
    </div>
  );
}
