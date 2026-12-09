import type { ReactNode } from "react";

/**
 * Light syntax highlighting of a stranger's code, for «Код» (`Sources`) and
 * the lines of a diff (`DiffView`): comments, strings, numbers and keywords,
 * nothing else. A small scanner per language, no parser: the text stays text
 * — React children of `span`s with a class (`tok-…`, colours `--code-…`),
 * never markup. A language comes by the extension; an unknown one, a file
 * over `MAX_BYTES` and a line over `MAX_LINE` are shown plain.
 */

/** A file larger than this is shown without highlighting. */
export const MAX_BYTES = 200 * 1024;
/** A line longer than this is shown without highlighting. */
export const MAX_LINE = 2000;

export interface Lang {
  /** Starts of a comment to the end of the line. */
  line: string[];
  /** Comments and strings that may run over lines: open, close, class. */
  blocks: [string, string, Kind][];
  /** Quotes of a string within a line. */
  quotes: string[];
  /** `'x'` is a char, a lone `'` is not a string (Rust lifetimes). */
  chars?: boolean;
  /** `'` after a letter is an apostrophe (YAML `don't`), not a string. */
  apostrophes?: boolean;
  keywords: Set<string>;
  /** Markdown: a line of `#…` is a heading. */
  headings?: boolean;
}

type Kind = "kw" | "str" | "num" | "com";

const words = (text: string) => new Set(text.split(/\s+/).filter(Boolean));
const C_BLOCK: [string, string, Kind][] = [["/*", "*/", "com"]];

const C_WORDS =
  "auto break case char const continue default do double else enum extern float for goto if inline int long register return short signed sizeof static struct switch typedef union unsigned void volatile while include define ifdef ifndef endif pragma bool true false nullptr NULL";
const CPP_WORDS =
  "class namespace template typename public private protected virtual override final new delete this using operator friend constexpr noexcept try catch throw static_cast dynamic_cast reinterpret_cast const_cast explicit mutable decltype";

const langs: Record<string, Lang> = {
  csharp: {
    line: ["//"],
    blocks: C_BLOCK,
    quotes: ['"', "'"],
    keywords: words(
      "abstract as base bool break byte case catch char checked class const continue decimal default delegate do double else enum event explicit extern false finally fixed float for foreach goto if implicit in int interface internal is lock long namespace new null object operator out override params private protected public readonly ref return sbyte sealed short sizeof stackalloc static string struct switch this throw true try typeof uint ulong unchecked unsafe ushort using var virtual void volatile while async await get set yield record init",
    ),
  },
  c: {
    line: ["//"],
    blocks: C_BLOCK,
    quotes: ['"', "'"],
    keywords: words(`${C_WORDS} ${CPP_WORDS}`),
  },
  rust: {
    line: ["//"],
    blocks: C_BLOCK,
    quotes: ['"'],
    chars: true,
    keywords: words(
      "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize f32 f64 bool char str String Vec Option Result Some None Ok Err",
    ),
  },
  js: {
    line: ["//"],
    blocks: [...C_BLOCK, ["`", "`", "str"]],
    quotes: ['"', "'"],
    keywords: words(
      "async await break case catch class const continue debugger default delete do else export extends false finally for from function if import in instanceof let new null of return static super switch this throw true try typeof undefined var void while yield interface type enum implements readonly as",
    ),
  },
  python: {
    line: ["#"],
    blocks: [
      ['"""', '"""', "str"],
      ["'''", "'''", "str"],
    ],
    quotes: ['"', "'"],
    keywords: words(
      "and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield self",
    ),
  },
  lua: {
    line: ["--"],
    blocks: [
      ["--[[", "]]", "com"],
      ["[[", "]]", "str"],
    ],
    quotes: ['"', "'"],
    keywords: words(
      "and break do else elseif end false for function goto if in local nil not or repeat return then true until while self",
    ),
  },
  gdscript: {
    line: ["#"],
    blocks: [['"""', '"""', "str"]],
    quotes: ['"', "'"],
    keywords: words(
      "and as await break class class_name const continue elif else enum export extends false for func if in is match not null onready or pass preload return self signal static super true var void while yield @export @onready",
    ),
  },
  shader: {
    line: ["//"],
    blocks: C_BLOCK,
    quotes: ['"'],
    keywords: words(
      `${C_WORDS} uniform varying attribute in out inout layout precision highp mediump lowp discard cbuffer struct register sampler sampler2D samplerCube texture2D Texture2D SamplerState float2 float3 float4 float4x4 half half2 half3 half4 int2 int3 int4 vec2 vec3 vec4 mat3 mat4 ivec2 ivec3 ivec4 shader_type render_mode Shader SubShader Pass CGPROGRAM ENDCG HLSLPROGRAM ENDHLSL`,
    ),
  },
  json: {
    line: [],
    blocks: [],
    quotes: ['"'],
    keywords: words("true false null"),
  },
  yaml: {
    line: ["#"],
    blocks: [],
    quotes: ['"', "'"],
    apostrophes: true,
    keywords: words("true false null yes no on off"),
  },
  toml: {
    line: ["#"],
    blocks: [
      ['"""', '"""', "str"],
      ["'''", "'''", "str"],
    ],
    quotes: ['"', "'"],
    keywords: words("true false"),
  },
  ini: {
    line: [";", "#"],
    blocks: [],
    quotes: ['"'],
    keywords: words("true false yes no on off"),
  },
  markdown: {
    line: [],
    blocks: [["<!--", "-->", "com"]],
    quotes: [],
    keywords: new Set(),
    headings: true,
  },
};

/** By extension: the scanner and the name of the language — one table for
 * the highlighting and the shares of languages in «Код» (`codeTools`). */
const byExtension: Record<string, [string, string]> = {
  cs: ["csharp", "C#"],
  c: ["c", "C"],
  h: ["c", "C"],
  cc: ["c", "C++"],
  cpp: ["c", "C++"],
  cxx: ["c", "C++"],
  hh: ["c", "C++"],
  hpp: ["c", "C++"],
  hxx: ["c", "C++"],
  inl: ["c", "C++"],
  rs: ["rust", "Rust"],
  js: ["js", "JavaScript"],
  mjs: ["js", "JavaScript"],
  cjs: ["js", "JavaScript"],
  jsx: ["js", "JavaScript"],
  ts: ["js", "TypeScript"],
  tsx: ["js", "TypeScript"],
  py: ["python", "Python"],
  pyw: ["python", "Python"],
  lua: ["lua", "Lua"],
  gd: ["gdscript", "GDScript"],
  hlsl: ["shader", "HLSL"],
  glsl: ["shader", "GLSL"],
  shader: ["shader", "ShaderLab"],
  gdshader: ["shader", "Godot Shader"],
  fx: ["shader", "HLSL"],
  cginc: ["shader", "ShaderLab"],
  compute: ["shader", "HLSL"],
  vert: ["shader", "GLSL"],
  frag: ["shader", "GLSL"],
  json: ["json", "JSON"],
  yaml: ["yaml", "YAML"],
  yml: ["yaml", "YAML"],
  toml: ["toml", "TOML"],
  ini: ["ini", "INI"],
  cfg: ["ini", "INI"],
  md: ["markdown", "Markdown"],
  markdown: ["markdown", "Markdown"],
};

/** The extension of a path in lower case; "" — none. */
function extensionOf(path: string) {
  const dot = path.lastIndexOf(".");
  return dot < path.lastIndexOf("/") + 1
    ? ""
    : path.slice(dot + 1).toLowerCase();
}

/** The name of the language of a file by its extension; null — unknown
 * (binary, media and everything not in the table). */
export function langName(path: string): string | null {
  return byExtension[extensionOf(path)]?.[1] ?? null;
}

/** The language of a file by its extension; null — shown plain (unknown,
 * or larger than `MAX_BYTES`). */
export function langOf(path: string, size = 0): Lang | null {
  if (size > MAX_BYTES) return null;
  const scanner = byExtension[extensionOf(path)]?.[0];
  return scanner ? (langs[scanner] ?? null) : null;
}

const WORD = /[A-Za-z_@][A-Za-z0-9_]*/y;
const NUMBER =
  /(?:0[xX][0-9a-fA-F_]+|\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)[A-Za-z0-9_]*/y;
const CHAR = /'(?:\\[^']{1,10}|[^\\'])'/y;

/** The open comment or string at the end of a line: its close and class. */
type Carry = [string, Kind] | null;

function at(re: RegExp, text: string, i: number) {
  re.lastIndex = i;
  return re.exec(text)?.[0] ?? null;
}

/** One line as pieces [class or null, text], and what stays open. */
function scan(
  text: string,
  lang: Lang,
  carry: Carry,
): [[Kind | null, string][], Carry] {
  const out: [Kind | null, string][] = [];
  const push = (kind: Kind | null, piece: string) => {
    const last = out[out.length - 1];
    if (last && last[0] === kind) last[1] += piece;
    else if (piece) out.push([kind, piece]);
  };
  if (lang.headings && !carry && /^#{1,6}\s/.test(text))
    return [[["kw", text]], null];
  let i = 0;
  scanning: while (i < text.length) {
    if (carry) {
      const end = text.indexOf(carry[0], i);
      if (end < 0) {
        push(carry[1], text.slice(i));
        return [out, carry];
      }
      push(carry[1], text.slice(i, end + carry[0].length));
      i = end + carry[0].length;
      carry = null;
      continue;
    }
    for (const [open, close, kind] of lang.blocks)
      if (text.startsWith(open, i)) {
        push(kind, open);
        i += open.length;
        carry = [close, kind];
        continue scanning;
      }
    for (const start of lang.line)
      if (text.startsWith(start, i)) {
        push("com", text.slice(i));
        break scanning;
      }
    const c = text[i];
    const apostrophe =
      lang.apostrophes && c === "'" && i > 0 && /\w/.test(text[i - 1]);
    if (lang.quotes.includes(c) && !apostrophe) {
      let j = i + 1;
      while (j < text.length && text[j] !== c) j += text[j] === "\\" ? 2 : 1;
      push("str", text.slice(i, j + 1));
      i = j + 1;
      continue;
    }
    if (lang.chars && c === "'") {
      const char = at(CHAR, text, i);
      if (char) {
        push("str", char);
        i += char.length;
        continue;
      }
    }
    const word = at(WORD, text, i);
    if (word) {
      push(lang.keywords.has(word) ? "kw" : null, word);
      i += word.length;
      continue;
    }
    const number = at(NUMBER, text, i);
    if (number) {
      push("num", number);
      i += number.length;
      continue;
    }
    push(null, c);
    i += 1;
  }
  return [out, carry];
}

/**
 * Lines of one piece of a file (a whole file, a hunk of a diff), each as
 * children for `.diff-text`: a plain string or spans of classes `tok-…`. A
 * comment or a string that runs over lines is carried to the next one.
 */
export function highlightLines(texts: string[], lang: Lang | null) {
  if (!lang) return texts as ReactNode[];
  let carry: Carry = null;
  return texts.map((text): ReactNode => {
    if (text.length > MAX_LINE) return text;
    const [pieces, next] = scan(text, lang, carry);
    carry = next;
    return pieces.map(([kind, piece], i) =>
      kind ? (
        <span key={i} className={`tok-${kind}`}>
          {piece}
        </span>
      ) : (
        piece
      ),
    );
  });
}

/**
 * Lines of one hunk of a diff: the old side (common and removed lines) and
 * the new side (common and added ones) are carried apart, so a comment opened
 * in a removed line does not colour the added lines after it.
 */
export function highlightHunk(
  lines: { sign: string; text: string }[],
  lang: Lang | null,
) {
  if (!lang) return lines.map((line) => line.text);
  const side = (skip: string) => {
    const own = lines.filter((line) => line.sign !== skip);
    const texts = highlightLines(
      own.map((line) => line.text),
      lang,
    );
    return new Map(own.map((line, n) => [line, texts[n]]));
  };
  const before = side("add");
  const after = side("remove");
  return lines.map((line) => after.get(line) ?? before.get(line));
}
