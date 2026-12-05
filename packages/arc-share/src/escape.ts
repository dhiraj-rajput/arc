const graphemeSegmenter = new Intl.Segmenter("en", { granularity: "grapheme" });

const COMBINING_MARK_RE = /^\p{M}+$/u;
const WIDE_CHAR_RE =
  /[\p{Emoji_Presentation}\u1100-\u115F\u2329\u232A\u2E80-\u303E\u3040-\u3247\u3250-\u4DBF\u4E00-\uA4C6\uA960-\uA97C\uAC00-\uD7A3\uF900-\uFAFF\uFE10-\uFE19\uFE30-\uFE6B\uFF01-\uFF60\uFFE0-\uFFE6\u{1F300}-\u{1FAFF}]/u;

function isZeroWidthSegment(segment: string): boolean {
  if (segment.length === 0 || COMBINING_MARK_RE.test(segment)) {
    return true;
  }
  for (const ch of segment) {
    const code = ch.codePointAt(0) ?? 0;
    const isZw =
      (code >= 0x200b && code <= 0x200d) || code === 0x2060 || (code >= 0xfe00 && code <= 0xfe0f);
    if (!isZw) {
      return false;
    }
  }
  return true;
}

function isBidiControl(code: number): boolean {
  return (code >= 0x202a && code <= 0x202e) || (code >= 0x2066 && code <= 0x2069);
}

function isControlCode(code: number): boolean {
  return (code >= 0x00 && code <= 0x1f) || code === 0x7f || (code >= 0x80 && code <= 0x9f);
}

function skipCsiBody(input: string, start: number): number {
  let idx = start;
  while (idx < input.length) {
    const c = input.charCodeAt(idx);
    if (c >= 0x30 && c <= 0x3f) {
      idx += 1;
    } else {
      break;
    }
  }
  while (idx < input.length) {
    const c = input.charCodeAt(idx);
    if (c >= 0x20 && c <= 0x2f) {
      idx += 1;
    } else {
      break;
    }
  }
  if (idx < input.length) {
    const finalByte = input.charCodeAt(idx);
    if (finalByte >= 0x40 && finalByte <= 0x7e) {
      idx += 1;
    }
  }
  return idx;
}

function skipStringTerminatedSequence(input: string, start: number): number {
  let idx = start;
  while (idx < input.length) {
    const c = input.charCodeAt(idx);
    if (c === 0x07 || c === 0x9c) {
      return idx + 1;
    }
    if (c === 0x1b && idx + 1 < input.length && input.charCodeAt(idx + 1) === 0x5c) {
      return idx + 2;
    }
    if (c === 0x0a || c === 0x0d) {
      return idx + 1;
    }
    idx += 1;
  }
  return idx;
}

function graphemeWidth(segment: string): number {
  if (isZeroWidthSegment(segment)) {
    return 0;
  }
  if (WIDE_CHAR_RE.test(segment)) {
    return 2;
  }
  return 1;
}

export function displayWidth(input: string): number {
  let width = 0;
  for (const { segment } of graphemeSegmenter.segment(input)) {
    width += graphemeWidth(segment);
  }
  return width;
}

function truncateToWidth(input: string, maxWidth: number): string {
  if (maxWidth <= 0) {
    return "";
  }
  const segments = Array.from(graphemeSegmenter.segment(input), (item) => ({
    text: item.segment,
    width: graphemeWidth(item.segment),
  }));

  const totalWidth = segments.reduce((sum, item) => sum + item.width, 0);
  if (totalWidth <= maxWidth) {
    return input;
  }

  if (maxWidth === 1) {
    return "…";
  }

  const budget = maxWidth - 1;
  let used = 0;
  let out = "";
  for (const item of segments) {
    if (used + item.width > budget) {
      break;
    }
    out += item.text;
    used += item.width;
  }
  return `${out}…`;
}

export function sanitizeTerminalText(input: string, maxWidth?: number): string {
  let out = "";
  let i = 0;

  while (i < input.length) {
    const code = input.codePointAt(i);
    if (code === undefined) {
      break;
    }

    if (code === 0x1b) {
      if (i + 1 >= input.length) {
        i += 1;
        continue;
      }
      const next = input.charCodeAt(i + 1);
      if (next === 0x5b) {
        i = skipCsiBody(input, i + 2);
        continue;
      }
      if (next === 0x5d || next === 0x50 || next === 0x58 || next === 0x5e || next === 0x5f) {
        i = skipStringTerminatedSequence(input, i + 2);
        continue;
      }
      if (next >= 0x20 && next <= 0x7e) {
        i += 2;
        continue;
      }
      i += 1;
      continue;
    }

    if (code === 0x9b) {
      i = skipCsiBody(input, i + 1);
      continue;
    }

    if (code === 0x9d || code === 0x90 || code === 0x98 || code === 0x9e || code === 0x9f) {
      i = skipStringTerminatedSequence(input, i + 1);
      continue;
    }

    const step = code > 0xffff ? 2 : 1;

    if (isControlCode(code)) {
      i += step;
      continue;
    }

    if (isBidiControl(code)) {
      out += `[U+${code.toString(16).toUpperCase().padStart(4, "0")}]`;
      i += step;
      continue;
    }

    out += String.fromCodePoint(code);
    i += step;
  }

  if (maxWidth !== undefined) {
    return truncateToWidth(out, maxWidth);
  }
  return out;
}
