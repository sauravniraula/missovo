import { useEffect, useState } from "react";
import { useApp } from "../../lib/app";
import "./compose.css";
import { arrange, useDock } from "./dock";
import { Editor } from "./Editor";
import { eachSession, releaseSessions } from "./session";

/** Editors docked at the bottom right, the oldest in the corner. */
export function ComposeDock() {
  const composers = useApp((s) => s.composers);
  const mailVersion = useApp((s) => s.mailVersion);
  const { sizes, recent } = useDock();
  const [windowWidth, setWindowWidth] = useState(window.innerWidth);

  useEffect(() => {
    const onResize = () => setWindowWidth(window.innerWidth);
    // The app may be about to quit, so nothing waits for the autosave.
    const saveAll = () => eachSession((session) => void session.flush());
    window.addEventListener("resize", onResize);
    window.addEventListener("blur", saveAll);
    window.addEventListener("pagehide", saveAll);
    return () => {
      window.removeEventListener("resize", onResize);
      window.removeEventListener("blur", saveAll);
      window.removeEventListener("pagehide", saveAll);
    };
  }, []);

  useEffect(() => releaseSessions(composers), [composers]);
  // Another app may have changed a draft that is open here.
  useEffect(() => eachSession((session) => session.check()), [mailVersion]);

  if (!composers.length) return null;
  const { size, width } = arrange(composers.map((c) => c.key), sizes, recent, windowWidth);
  const large = composers.find((c) => size(c.key) === "large");
  return (
    <div className="dock">
      {large && <div className="dock-scrim" onPointerDown={() => useDock.getState().setSize(large.key, "open")} />}
      {composers.map((composer) => (
        <Editor key={composer.key} composer={composer} size={size(composer.key)} width={width} />
      ))}
    </div>
  );
}
