import { ChevronDown, Copy, Ellipsis, Forward, ImageOff, Paperclip, Reply, ReplyAll } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Avatar, Button, IconButton, Menu } from "../../components";
import { call, openUrlUnchecked } from "../../lib/api";
import { useApp } from "../../lib/app";
import { addressName, fullTime, shortTime } from "../../lib/format";
import type { Account, Address, Message } from "../../lib/types";
import { Attachments, listed } from "./Attachments";
import { HtmlBody } from "./HtmlBody";
import { copyText } from "./links";
import { contentIds, prepareHtml } from "./prepareHtml";
import { mailtoDraft, safeUrl } from "../../lib/links";
import { isOwn, messageText, type ReplyKind } from "./reply";
import { TextBody } from "./TextBody";

interface MessageItemProps {
  message: Message;
  expanded: boolean;
  /** Null when it is the only message and always open. */
  onToggle: (() => void) | null;
  imagesAllowed: boolean;
  onLoadImages: () => void;
  onReply: (kind: ReplyKind, message: Message) => void;
  accounts: Account[];
}

export function MessageItem({ message, expanded, onToggle, onReply, accounts, ...images }: MessageItemProps) {
  const [menu, setMenu] = useState<Element | null>(null);
  const sender = isOwn(message.from, accounts) ? "Me" : addressName(message.from);
  const files = listed(message);
  const head = (
    <>
      <Avatar address={message.from} size={expanded ? 36 : 28} />
      <span className="r-msg-who">
        <span className="r-msg-name truncate">{sender}</span>
        {expanded
          ? message.from.name.trim() && <span className="r-msg-email truncate">{message.from.email}</span>
          : <span className="r-msg-snippet truncate">{snippet(message)}</span>}
      </span>
      {!expanded && files.length > 0 && <Paperclip size={13} className="r-msg-clip" aria-label="Has attachments" />}
      <time className="r-msg-time num" dateTime={new Date(message.date * 1000).toISOString()} title={fullTime(message.date)}>
        {shortTime(message.date)}
      </time>
    </>
  );

  return (
    <article className="r-msg" data-expanded={expanded || undefined} data-message={message.id} tabIndex={-1} aria-label={`Message from ${sender}, ${fullTime(message.date)}`}>
      <div className="r-msg-top">
        {onToggle
          ? <button type="button" className="r-msg-head" aria-expanded={expanded} onClick={onToggle}>{head}</button>
          : <div className="r-msg-head selectable">{head}</div>}
        {expanded && (
          <div className="r-msg-actions">
            <IconButton label="Reply to this message" size="s" onClick={() => onReply("reply", message)}><Reply size={15} /></IconButton>
            <IconButton
              label="More for this message" size="s" aria-haspopup="menu" aria-expanded={!!menu}
              onClick={(event) => {
                const el = event.currentTarget;
                setMenu((now) => (now ? null : el));
              }}
            >
              <Ellipsis size={15} />
            </IconButton>
            <Menu
              anchor={menu} onClose={() => setMenu(null)} label="Message" align="end"
              items={[
                { label: "Reply", icon: <Reply size={15} />, run: () => onReply("reply", message) },
                { label: "Reply all", icon: <ReplyAll size={15} />, run: () => onReply("replyAll", message) },
                { label: "Forward", icon: <Forward size={15} />, run: () => onReply("forward", message) },
                "separator",
                { label: "Copy message text", icon: <Copy size={15} />, run: () => void copyText(messageText(message), "Message text copied") },
              ]}
            />
          </div>
        )}
      </div>
      {expanded && <Expanded message={message} files={files} accounts={accounts} {...images} />}
    </article>
  );
}

const snippet = (message: Message) => messageText(message).replace(/^>.*$/gm, "").replace(/\s+/g, " ").trim().slice(0, 200) || "No text";

interface ExpandedProps extends Pick<MessageItemProps, "message" | "imagesAllowed" | "onLoadImages" | "accounts"> {
  files: Message["attachments"];
}

function Expanded({ message, files, imagesAllowed, onLoadImages, accounts }: ExpandedProps) {
  const inline = useInlineImages(message);
  return (
    <div className="r-msg-main">
      <Recipients message={message} accounts={accounts} />
      {message.html ? (
        <>
          {!imagesAllowed && <BlockedImages message={message} onLoad={onLoadImages} />}
          {inline
            ? <HtmlBody html={message.html} images={imagesAllowed} inline={inline} title={`Message from ${addressName(message.from)}`} />
            : <div className="r-html-wait" aria-busy="true" />}
        </>
      ) : <TextBody text={message.text} />}
      {files.length > 0 && <Attachments files={files} images={inline ?? {}} />}
    </div>
  );
}

const NO_IMAGES: Record<string, string> = {};

/** Null while they are on their way. Missing pictures never hold back the message. */
function useInlineImages(message: Message): Record<string, string> | null {
  const { id, html, attachments } = message;
  const wanted = useMemo(
    () => (html ? contentIds(html).size > 0 : false) || attachments.some((a) => a.mimeType.startsWith("image/")),
    [html, attachments.length],
  );
  const [images, setImages] = useState<Record<string, string> | null>(wanted ? null : NO_IMAGES);
  useEffect(() => {
    if (!wanted) return;
    let current = true;
    call("inline_images", { messageId: id }).then(
      (found) => current && setImages(found),
      (error) => {
        console.error(error);
        if (current) setImages(NO_IMAGES);
      },
    );
    return () => {
      current = false;
    };
  }, [id, wanted]);
  return images;
}

function BlockedImages({ message, onLoad }: { message: Message; onLoad: () => void }) {
  // Counted here as well, in case the core has missed one.
  const count = useMemo(() => Math.max(message.remoteImages, prepareHtml(message.html ?? "", false, {}).blocked), [message.html, message.remoteImages]);
  const always = () => {
    const { appSettings, saveAppSettings } = useApp.getState();
    void saveAppSettings({ ...appSettings, loadRemoteImages: true });
  };
  if (!count) return null;
  return (
    <div className="r-bar" role="group" aria-label="Remote images">
      <ImageOff size={14} aria-hidden />
      <span className="r-bar-text">{count === 1 ? "1 remote image blocked." : `${count} remote images blocked.`}<span className="r-bar-more"> Loading images can tell the sender you opened this.</span></span>
      <Button variant="quiet" size="s" onClick={onLoad}>Load images</Button>
      <Button variant="quiet" size="s" onClick={always}>Always load</Button>
    </div>
  );
}

const SHOWN = 3;
/** GitHub adds the reason for a message as a recipient: "Review requested"
 *  <review_requested@noreply.github.com>. Not a person, and next to Unsubscribe it reads like a state. */
const isReason = ({ name, email }: Address) => email.toLowerCase() === `${name.trim().toLowerCase().replace(/ /g, "_")}@noreply.github.com`;

function Recipients({ message, accounts }: { message: Message; accounts: Account[] }) {
  const [open, setOpen] = useState(false);
  const all = [...message.to, ...message.cc];
  const name = (a: Address) => (isOwn(a, accounts) ? "me" : addressName(a));
  const people = all.some((a) => !isReason(a)) ? all.filter((a) => !isReason(a)) : all;
  const more = people.length - SHOWN;
  const line = all.length ? `To ${people.slice(0, SHOWN).map(name).join(", ")}${more > 0 ? ` and ${more} more` : ""}` : "No recipients shown";
  return (
    <div className="r-people">
      <div className="r-people-line">
        <button type="button" className="r-people-toggle" aria-expanded={open} aria-label={`${line}. ${open ? "Hide" : "Show"} details`} onClick={() => setOpen(!open)}>
          <span className="truncate">{line}</span>
          <ChevronDown size={13} className="r-chevron" aria-hidden />
        </button>
        {message.unsubscribe && <Unsubscribe message={message} link={message.unsubscribe} />}
      </div>
      {open && (
        <dl className="r-details">
          <Row label="From" list={[message.from]} />
          {message.replyTo.length > 0 && <Row label="Reply to" list={message.replyTo} />}
          {message.to.length > 0 && <Row label="To" list={message.to} />}
          {message.cc.length > 0 && <Row label="Cc" list={message.cc} />}
          <dt>Date</dt>
          <dd className="selectable">{fullTime(message.date)}</dd>
        </dl>
      )}
    </div>
  );
}

/** What was opened to unsubscribe, by message. Whether the sender acted on it cannot be known. */
const left = new Map<number, string>();

function Unsubscribe({ message, link }: { message: Message; link: string }) {
  const [state, setState] = useState(left.get(message.id));
  const done = (text: string) => {
    left.set(message.id, text);
    setState(text);
  };
  const leave = () => {
    const { compose, fail } = useApp.getState();
    const url = safeUrl(link);
    if (url && url.protocol !== "mailto:") return void openUrlUnchecked(url.href).then(() => done("Unsubscribe page opened"), fail);
    const draft = mailtoDraft(link);
    if (!draft) return fail("The unsubscribe address in this message is not valid.");
    compose({ ...draft, subject: draft.subject || "Unsubscribe", accountId: message.accountId });
    done("Unsubscribe message started");
  };
  return (
    <span className="r-unsubscribe">
      <span role="status" hidden={!state}>{state}</span>
      <button type="button" className="r-text-button" onClick={leave}>{state ? "Open again" : "Unsubscribe"}</button>
    </span>
  );
}

function Row({ label, list }: { label: string; list: Address[] }) {
  return (
    <>
      <dt>{label}</dt>
      <dd>
        {list.map((a, i) => (
          <span className="r-address" key={i}>
            <span className="selectable">{a.name.trim() && <>{a.name.trim()} </>}<span className="r-address-email">{a.email}</span></span>
            <IconButton label={`Copy ${a.email}`} size="s" onClick={() => void copyText(a.email, "Address copied")}><Copy size={13} /></IconButton>
          </span>
        ))}
      </dd>
    </>
  );
}
