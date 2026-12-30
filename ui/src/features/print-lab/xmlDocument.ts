/** A read-only XML document for a Web Worker, which has no `DOMParser`.
 *
 * It answers what Three.js's 3MF loader and `loadMesh` ask of a document, and
 * nothing more. A big model has millions of `<vertex>` and `<triangle>`
 * elements, so the tree is a few typed arrays, and an element object exists only
 * while someone looks at it. */

const LT = 60;
const GT = 62;
const SLASH = 47;
const DOUBLE_QUOTE = 34;
const SINGLE_QUOTE = 39;

const ENTITIES: Record<string, string | undefined> = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };

const isSpace = (code: number) => code === 32 || code === 10 || code === 13 || code === 9;
const localPart = (name: string) => name.slice(name.indexOf(":") + 1);
const broken = () => new Error("This 3MF file has broken XML in it.");

function unescape(text: string): string {
  if (!text.includes("&")) return text;
  return text.replace(/&(#x[\da-f]+|#\d+|\w+);/gi, (whole, name: string) => {
    if (!name.startsWith("#")) return ENTITIES[name] ?? whole;
    const code = /^#x/i.test(name) ? Number.parseInt(name.slice(2), 16) : Number(name.slice(1));
    return code <= 0x10ffff ? String.fromCodePoint(code) : whole;
  });
}

/** Whole numbers in one block of memory that doubles as it fills. */
class Numbers {
  private data = new Uint32Array(1024);
  length = 0;

  push(value: number): void {
    if (this.length === this.data.length) {
      const next = new Uint32Array(this.data.length * 2);
      next.set(this.data);
      this.data = next;
    }
    this.data[this.length++] = value;
  }

  at(index: number): number {
    return this.data[index];
  }

  set(index: number, value: number): void {
    this.data[index] = value;
  }
}

/** The elements in the order they open. */
interface Tree {
  text: string;
  names: string[];
  /** Index into `names`. */
  name: Numbers;
  /** Where the opening tag's `<` and `>` are. */
  open: Numbers;
  close: Numbers;
  /** The element after this one's last descendant. */
  next: Numbers;
  /** Where the element's content ends. */
  end: Numbers;
}

function after(text: string, mark: string, from: number): number {
  const at = text.indexOf(mark, from);
  if (at < 0) throw broken();
  return at + mark.length;
}

/** Where a tag's `>` is. An attribute may have one in its value. */
function tagEnd(text: string, from: number): number {
  let quote = 0;
  for (let i = from; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (quote) {
      if (code === quote) quote = 0;
    } else if (code === GT) {
      return i;
    } else if (code === DOUBLE_QUOTE || code === SINGLE_QUOTE) {
      quote = code;
    } else if (code === LT) {
      break;
    }
  }
  throw broken();
}

function read(text: string): Tree {
  const tree: Tree = { text, names: [], name: new Numbers(), open: new Numbers(), close: new Numbers(), next: new Numbers(), end: new Numbers() };
  const known = new Map<string, number>();
  const parents: number[] = [];
  let at = text.indexOf("<");
  while (at >= 0) {
    if (text.startsWith("<?", at)) {
      at = after(text, "?>", at);
    } else if (text.startsWith("<!--", at)) {
      at = after(text, "-->", at);
    } else if (text.startsWith("<![CDATA[", at)) {
      at = after(text, "]]>", at);
    } else if (text.startsWith("<!", at)) {
      const close = after(text, ">", at);
      const inner = text.indexOf("[", at);
      at = inner >= 0 && inner < close ? after(text, ">", after(text, "]", inner)) : close;
    } else if (text.charCodeAt(at + 1) === SLASH) {
      const close = after(text, ">", at);
      const element = parents.pop();
      if (element === undefined || text.slice(at + 2, close - 1).trim() !== tree.names[tree.name.at(element)]) throw broken();
      tree.end.set(element, at);
      tree.next.set(element, tree.name.length);
      at = close;
    } else {
      const close = tagEnd(text, at + 1);
      const empty = text.charCodeAt(close - 1) === SLASH;
      let nameEnd = at + 1;
      while (nameEnd < close && !isSpace(text.charCodeAt(nameEnd)) && text.charCodeAt(nameEnd) !== SLASH) nameEnd++;
      const name = text.slice(at + 1, nameEnd);
      let id = known.get(name);
      if (id === undefined) {
        if (!name || (parents.length === 0 && tree.name.length > 0)) throw broken();
        id = tree.names.push(name) - 1;
        known.set(name, id);
      }
      const element = tree.name.length;
      tree.name.push(id);
      tree.open.push(at);
      tree.close.push(close);
      tree.next.push(element + 1);
      tree.end.push(close + 1);
      if (!empty) parents.push(element);
      at = close + 1;
    }
    at = text.indexOf("<", at);
  }
  if (parents.length > 0 || tree.name.length === 0) throw broken();
  return tree;
}

/** Array-like, and makes each element when it is asked for. */
function elements(tree: Tree, found: Numbers): ArrayLike<XmlElement> {
  return new Proxy({ length: found.length } as ArrayLike<XmlElement>, {
    get(target, key) {
      if (key === "length") return found.length;
      const index = typeof key === "string" ? Number(key) : NaN;
      if (Number.isInteger(index)) return index >= 0 && index < found.length ? new XmlElement(tree, found.at(index)) : undefined;
      return Reflect.get(target, key) as unknown;
    },
  });
}

export interface XmlAttribute {
  name: string;
  value: string;
  specified: true;
}

export class XmlElement {
  private read: XmlAttribute[] | null = null;
  private readonly tree: Tree;
  private readonly index: number;

  constructor(tree: Tree, index: number) {
    this.tree = tree;
    this.index = index;
  }

  get nodeName(): string {
    return this.tree.names[this.tree.name.at(this.index)];
  }

  get localName(): string {
    return localPart(this.nodeName);
  }

  get attributes(): XmlAttribute[] {
    if (this.read) return this.read;
    const { text } = this.tree;
    const close = this.tree.close.at(this.index);
    const found: XmlAttribute[] = [];
    let at = this.tree.open.at(this.index) + 1 + this.nodeName.length;
    for (;;) {
      while (at < close && isSpace(text.charCodeAt(at))) at++;
      const equals = text.indexOf("=", at);
      if (equals < 0 || equals >= close) break;
      let start = equals + 1;
      while (isSpace(text.charCodeAt(start))) start++;
      const quote = text.charCodeAt(start);
      if (quote !== DOUBLE_QUOTE && quote !== SINGLE_QUOTE) throw broken();
      const end = text.indexOf(quote === DOUBLE_QUOTE ? '"' : "'", start + 1);
      found.push({ name: text.slice(at, equals).trim(), value: unescape(text.slice(start + 1, end)), specified: true });
      at = end + 1;
    }
    this.read = found;
    return found;
  }

  getAttribute(name: string): string | null {
    for (const attribute of this.attributes) if (attribute.name === name) return attribute.value;
    return null;
  }

  get children(): ArrayLike<XmlElement> {
    const found = new Numbers();
    const last = this.tree.next.at(this.index);
    for (let i = this.index + 1; i < last; i = this.tree.next.at(i)) found.push(i);
    return elements(this.tree, found);
  }

  get textContent(): string {
    const { text, close, end } = this.tree;
    const inner = text.slice(close.at(this.index) + 1, end.at(this.index));
    return inner
      .split(/(<!\[CDATA\[[\s\S]*?\]\]>)/)
      .map((part) => part.startsWith("<![CDATA[") ? part.slice(9, -3) : unescape(part.replace(/<!--[\s\S]*?-->|<[^>]*>/g, "")))
      .join("");
  }

  /** `selector` is one local name, or two for a descendant of another element. */
  querySelectorAll(selector: string): ArrayLike<XmlElement> {
    const [outer, inner] = selector.split(" ");
    const found = new Numbers();
    if (inner === undefined) {
      this.find(outer, this.index + 1, this.tree.next.at(this.index), found);
    } else {
      const around = new Numbers();
      this.find(outer, this.index + 1, this.tree.next.at(this.index), around);
      let from = 0;
      for (let i = 0; i < around.length; i++) {
        const last = this.tree.next.at(around.at(i));
        // One of these inside another was searched with it.
        this.find(inner, Math.max(from, around.at(i) + 1), last, found);
        from = Math.max(from, last);
      }
    }
    return elements(this.tree, found);
  }

  querySelector(selector: string): XmlElement | null {
    return this.querySelectorAll(selector)[0] ?? null;
  }

  private find(name: string, from: number, to: number, found: Numbers): void {
    const wanted = this.tree.names.map((full) => localPart(full) === name);
    if (!wanted.includes(true)) return;
    for (let i = from; i < to; i++) if (wanted[this.tree.name.at(i)]) found.push(i);
  }
}

export class XmlDocument {
  readonly documentElement: XmlElement;

  constructor(text: string) {
    this.documentElement = new XmlElement(read(text), 0);
  }

  querySelectorAll(selector: string): ArrayLike<XmlElement> {
    return this.documentElement.querySelectorAll(selector);
  }

  querySelector(selector: string): XmlElement | null {
    return this.documentElement.localName === selector ? this.documentElement : this.documentElement.querySelector(selector);
  }
}

/** Stands in for `DOMParser` where there is none. */
export class XmlParser {
  parseFromString(text: string): XmlDocument {
    return new XmlDocument(text);
  }
}
