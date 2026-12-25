import { CalendarDays, Download, File, FileArchive, FileCode, FileHeadphone, FileImage, FilePlay, FileSpreadsheet, FileText, Presentation, type LucideIcon } from "lucide-react";
import { useState } from "react";
import { IconButton, Spinner } from "../../components";
import { call, pickSavePath } from "../../lib/api";
import { useApp } from "../../lib/app";
import { fileSize } from "../../lib/format";
import type { Attachment, Message } from "../../lib/types";

const ICONS: [type: RegExp, icon: LucideIcon, hue: string][] = [
  [/^image\//, FileImage, "purple"],
  [/^audio\//, FileHeadphone, "orange"],
  [/^video\//, FilePlay, "pink"],
  [/calendar|\.ics$/, CalendarDays, "red"],
  [/spreadsheet|excel|csv|\.(xlsx?|ods|numbers)$/, FileSpreadsheet, "green"],
  [/presentation|powerpoint|\.(pptx?|odp|key)$/, Presentation, "orange"],
  [/zip|compressed|tar|rar|7z|\.(zip|gz|dmg)$/, FileArchive, "amber"],
  [/html|javascript|json|xml$|x-sh/, FileCode, "blue"],
  [/pdf|word|document|^text\/|rtf/, FileText, "red"],
];
const kindOf = (a: Attachment) => ICONS.find(([type]) => type.test(a.mimeType.toLowerCase()) || type.test(a.filename.toLowerCase())) ?? ([, File, "gray"] as const);

/** Without the marks that can make "exe.pdf" out of "fdp.exe", and never a path. */
export function cleanName(filename: string): string {
  const name = filename.replace(/[\u0000-\u001f\u007f\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g, "").replace(/[/\\:]/g, "_").replace(/^\.+/, "").trim();
  return name.slice(-180) || "attachment";
}

/** Attachments the body does not already show. */
export function listed(message: Message): Attachment[] {
  const embeds = /\bcid:/i.test(message.html ?? "");
  return message.attachments.filter((a) => !(a.inline && embeds && a.mimeType.startsWith("image/")));
}

/** inline_images is keyed by content id. Mail programs build that from the file name. */
function thumbnail(a: Attachment, images: Record<string, string>): string | null {
  if (!a.mimeType.startsWith("image/")) return null;
  const key = Object.keys(images).find((id) => id === a.filename || id.startsWith(`${a.filename}@`));
  const data = key && images[key];
  return data && data.startsWith("data:image/") ? data : null;
}

export function Attachments({ files, images }: { files: Attachment[]; images: Record<string, string> }) {
  return (
    <section className="r-files" aria-label="Attachments">
      <h3 className="r-files-title">{files.length === 1 ? "1 attachment" : `${files.length} attachments`}</h3>
      <ul className="r-files-list">
        {files.map((file) => <FileRow key={file.id} file={file} thumb={thumbnail(file, images)} />)}
      </ul>
    </section>
  );
}

function FileRow({ file, thumb }: { file: Attachment; thumb: string | null }) {
  const [busy, setBusy] = useState<"open" | "save" | null>(null);
  const { fail, toast } = useApp.getState();
  const [, Icon, hue] = kindOf(file);
  const name = cleanName(file.filename);
  // The end of the name stays visible: that is where a file says what it is.
  const dot = name.lastIndexOf(".");
  const [stem, end] = dot > 0 && name.length - dot <= 8 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];

  const run = async (kind: "open" | "save", work: () => Promise<void>) => {
    if (busy) return;
    setBusy(kind);
    try {
      await work();
    } catch (error) {
      fail(error);
    } finally {
      setBusy(null);
    }
  };
  const open = () => run("open", () => call("open_attachment", { id: file.id }));
  const save = () =>
    run("save", async () => {
      const path = await pickSavePath(name);
      if (!path) return;
      await call("save_attachment", { id: file.id, path });
      toast({ text: `Saved ${path.split(/[/\\]/).pop()}` });
    });

  return (
    <li className="r-file">
      <button type="button" className="r-file-open" aria-label={`Open ${name}, ${fileSize(file.size)}`} title={name} onClick={open}>
        {thumb ? <img className="r-file-thumb" src={thumb} alt="" /> : <span className="r-file-icon" style={{ background: `var(--hue-${hue}-bg)`, color: `var(--hue-${hue})` }}><Icon size={18} strokeWidth={1.75} aria-hidden /></span>}
        <span className="r-file-text">
          <span className="r-file-name"><span className="truncate">{stem}</span>{end}</span>
          <span className="r-file-size num">{busy === "open" ? <Spinner size={12} label="Opening" /> : fileSize(file.size)}</span>
        </span>
      </button>
      <IconButton label={`Save ${name}`} size="s" onClick={save} disabled={busy === "save"}><Download size={15} /></IconButton>
    </li>
  );
}
