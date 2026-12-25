import { useEffect } from "react";
import { call, on } from "../../lib/api";
import { pushToast } from "../../lib/shell";
import { eachSession } from "./session";

/** Stores open drafts when the app is about to quit, which waits a moment for the answer.
 *  Used by App itself, so that quitting is just as quick on screens without editors. */
export function useSaveBeforeQuit() {
  useEffect(
    () =>
      on("app:quit", async () => {
        const saves: Promise<boolean>[] = [];
        eachSession((session) => saves.push(session.flush()));
        const saved = (await Promise.all(saves)).every(Boolean);
        if (!saved) pushToast({ text: "A draft could not be saved, so Opentelex is still open. Quit again to leave without it.", tone: "error" });
        await call("finish_quit", { saved }).catch(console.error);
      }),
    [],
  );
}
