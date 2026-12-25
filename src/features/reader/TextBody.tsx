import { Ellipsis } from "lucide-react";
import { Fragment, useMemo, useState } from "react";
import { TextLink } from "./links";
import { linkify, splitQuotes, unquote } from "./plainText";

const MAX_DEPTH = 6;
/** A short quote with an answer under it is part of the conversation. */
const SHORT_QUOTE = 4;

export function TextBody({ text }: { text: string }) {
  const parts = useMemo(() => splitQuotes(text), [text]);
  if (!parts.length) return <p className="r-text r-text-none">This message has no text.</p>;
  return (
    <div className="r-text selectable">
      {parts.map((part, i) => {
        if (!part.quote) return <Words key={i} text={part.text} />;
        const answered = i < parts.length - 1 && part.text.split("\n").length <= SHORT_QUOTE;
        return answered || parts.length === 1 ? <Quote key={i} text={part.text} depth={0} /> : <HiddenQuote key={i} text={part.text} />;
      })}
    </div>
  );
}

function HiddenQuote({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <QuoteToggle open={open} onToggle={() => setOpen(!open)} />
      {open && <Quote text={text} depth={0} />}
    </>
  );
}

export function QuoteToggle({ open, onToggle }: { open: boolean; onToggle: () => void }) {
  const label = open ? "Hide quoted text" : "Show quoted text";
  return (
    <button type="button" className="r-quote-toggle" aria-expanded={open} aria-label={label} title={label} onClick={onToggle}>
      <Ellipsis size={14} aria-hidden />
    </button>
  );
}

function Quote({ text, depth }: { text: string; depth: number }) {
  const lines = text.split("\n");
  const first = lines.findIndex((line) => line.startsWith(">"));
  if (first < 0 || depth >= MAX_DEPTH) return <Words text={text} className="r-quote-line" />;
  const inner = unquote(lines.slice(first).join("\n"));
  return (
    <>
      {first > 0 && <Words text={lines.slice(0, first).join("\n").trimEnd()} className="r-quote-line" />}
      <blockquote className="r-quote">
        {splitQuotes(inner).map((part, i) => (part.quote ? <Quote key={i} text={part.text} depth={depth + 1} /> : <Words key={i} text={part.text} />))}
      </blockquote>
    </>
  );
}

function Words({ text, className = "" }: { text: string; className?: string }) {
  const pieces = useMemo(() => linkify(text), [text]);
  return (
    <div className={`r-words ${className}`}>
      {pieces.map((piece, i) => (typeof piece === "string" ? <Fragment key={i}>{piece}</Fragment> : <TextLink key={i} url={piece.url} text={piece.text} />))}
    </div>
  );
}
