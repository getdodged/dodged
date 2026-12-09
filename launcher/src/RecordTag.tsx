/**
 * «№N · 8 hex» next to a name: two curators may share a name. The number is
 * in the text font, the hash is monospaced (design-system §9); a tag without
 * a number is the hash alone.
 */
export default function RecordTag({ tag }: { tag: string }) {
  const hash = tag.lastIndexOf(" ") + 1;
  return (
    <span className="record-tag">
      {tag.slice(0, hash)}
      <code>{tag.slice(hash)}</code>
    </span>
  );
}
