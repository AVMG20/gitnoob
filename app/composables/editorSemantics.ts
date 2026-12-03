import { Prec, type EditorState, type Extension, type Range } from '@codemirror/state'
import { Decoration, ViewPlugin, type DecorationSet, type EditorView, type ViewUpdate } from '@codemirror/view'
import { highlightingFor, language, syntaxTree } from '@codemirror/language'
import { Tag, tags as t } from '@lezer/highlight'
import type { SyntaxNode } from '@lezer/common'

/**
 * The colours the grammars cannot give, worked out from the syntax tree the way
 * PhpStorm's highlighter does: a parameter is not a local, `$this` and `self`
 * are not keywords, `TAX` is a constant, `Invoice` in `Invoice::make()` and
 * `new Invoice` is a class, and `@param` in a doc comment is a tag.
 *
 * The grammars tag every `$name` alike and every bare `Name` alike, so these
 * are decorations laid over the lines on screen, inside the syntax colours (so
 * theirs win). Each is one of the tags below, coloured from the Shiki theme
 * like every other tag (`SCOPES` in useCodeMirror.ts); a theme with no colour
 * for one leaves the token as the grammar coloured it.
 */

/** A parameter of the function the name is used in, and its definition. */
export const parameterTag = Tag.define(t.variableName)
/** `$this`, `self`, `static`, `parent`: the language's own names for the object and class. */
export const selfTag = Tag.define(t.self)
/** A constant: `TAX`, `Invoice::TAX`, `PHP_EOL`, an enum case. */
export const constantTag = Tag.define(t.variableName)
/** A class named in code: `Invoice::make()`, `new Invoice`, `extends Model`. */
export const classRefTag = Tag.define(t.className)
/** A doc comment, `/** … *\/`. */
export const docCommentTag = Tag.define(t.docComment)
/** `@param`, `@return` and the other tags in a doc comment. */
export const docTagTag = Tag.define(t.docComment)
/** The type after `@param`, `@var`, `@return`, `@throws`. */
export const docTypeTag = Tag.define(t.docComment)
/** A Vue directive: `v-if`, and the name after `:` or `@`. */
export const directiveTag = Tag.define(t.attributeName)

// Rust's, as RustRover tells them apart.

/** A module or crate in a path: `laravel::config::`. */
export const moduleTag = Tag.define(t.namespace)
/** An attribute: `#[derive(…)]`, `#[tokio::main]`. */
export const attributeTag = Tag.define(t.annotation)
/** A lifetime: `'a`, `'static`. */
export const lifetimeTag = Tag.define(t.labelName)
/** An enum variant: `Some`, `None`, `Ok`, `Shape::Circle`. */
export const enumMemberTag = Tag.define(t.variableName)
/** A generic parameter: the `T` in `fn take<T>(x: T)`. */
export const typeParamTag = Tag.define(t.typeName)
/** A primitive type: `u8`, `str`, `bool`. */
export const primitiveTag = Tag.define(t.typeName)
/** A name in a `use` line, before the text says what it is. */
export const useNameTag = Tag.define(t.name)
/** `{}`, `{name}`, `{:?}` in the string a `println!` or `format!` is given. */
export const formatTag = Tag.define(t.string)
/** `?` after an expression. */
export const tryTag = Tag.define(t.operator)
/** `code` in a doc comment. */
export const docCodeTag = Tag.define(t.docComment)
/** `# Examples` in a doc comment. */
export const docHeadingTag = Tag.define(t.docComment)
/** `\n`, `\t`, `é` inside a string. */
export const escapeTag = Tag.define(t.escape)

const FUNCTIONS = new Set([
  'MethodDeclaration',
  'FunctionDefinition',
  'FunctionDeclaration',
  'FunctionExpression',
  'ArrowFunction'
])

/** The names a function's parameters bind, by function. */
function parametersOf(fn: SyntaxNode, state: EditorState, cache: Map<number, Set<string>>): Set<string> {
  const known = cache.get(fn.from)
  if (known) return known
  const names = new Set<string>()
  const list = fn.getChild('ParamList')
  if (list) {
    // PHP: `Parameter/VariableName`. JavaScript: `VariableDefinition`, at any
    // depth (`{ a, b }` and `[a, b]` patterns), but not in a default value.
    // Python: a `VariableName` straight in the list, not after an `=`.
    const walk = (node: SyntaxNode) => {
      for (let child = node.firstChild; child; child = child.nextSibling) {
        if (child.name === 'VariableDefinition') names.add(state.sliceDoc(child.from, child.to))
        else if (child.name === 'VariableName' && node === list && child.prevSibling?.name !== 'AssignOp') {
          names.add(state.sliceDoc(child.from, child.to))
        }
        else if (child.name === 'Parameter') {
          const variable = child.getChild('VariableName')
          if (variable) names.add(state.sliceDoc(variable.from, variable.to))
        } else if (child.name === 'ObjectPattern' || child.name === 'ArrayPattern' || child.name === 'PatternProperty') {
          walk(child)
        }
      }
    }
    walk(list)
  }
  cache.set(fn.from, names)
  return names
}

/** The function a node is in whose parameter list binds `name`, if any. */
function boundBy(node: SyntaxNode, name: string, state: EditorState, cache: Map<number, Set<string>>) {
  for (let up = node.parent; up; up = up.parent) {
    if (!FUNCTIONS.has(up.name)) continue
    if (parametersOf(up, state, cache).has(name)) return true
    // A PHP closure sees only what it is handed; the outer function's
    // parameters do not reach into it unless `use` brings them.
    if (up.name === 'FunctionExpression' && up.getChild('UseList')) return false
  }
  return false
}

const ALL_CAPS = /^[A-Z][A-Z0-9_]*[A-Z0-9]$/
const SELF_NAMES = new Set(['self', 'static', 'parent'])
const DOC_TYPED = new Set(['param', 'var', 'return', 'throws', 'property', 'property-read', 'property-write', 'type', 'returns', 'method'])

type Mark = { from: number; to: number; tag: Tag }

/** The doc comment's tags, types and parameter names. */
function docMarks(text: string, from: number, out: Mark[]) {
  out.push({ from, to: from + text.length, tag: docCommentTag })
  const tag = /(^|[\s*{])@([a-zA-Z][\w-]*)/g
  for (let found = tag.exec(text); found; found = tag.exec(text)) {
    const start = found.index + found[1]!.length
    const end = start + 1 + found[2]!.length
    out.push({ from: from + start, to: from + end, tag: docTagTag })
    if (!DOC_TYPED.has(found[2]!.toLowerCase())) continue
    // `@param int|null $a`, `@param {string} name`, `@return static`.
    const rest = /^([ \t]+)(\{[^}\n]*\}|[^\s$*]+)?([ \t]+)?(\$?[A-Za-z_][\w]*)?/.exec(text.slice(end))
    if (!rest) continue
    let at = end + rest[1]!.length
    if (rest[2]) {
      out.push({ from: from + at, to: from + at + rest[2].length, tag: docTypeTag })
      at += rest[2].length
    }
    if (rest[4] && rest[3] && (found[2] === 'param' || rest[4].startsWith('$'))) {
      at += rest[3].length
      out.push({ from: from + at, to: from + at + rest[4].length, tag: parameterTag })
    }
  }
}

/** What to paint over the lines from `from` to `to`, in order. */
export function semanticMarks(state: EditorState, from: number, to: number): Mark[] {
  if (syntaxTree(state).type.name === 'SourceFile') {
    const lang = state.facet(language)?.name
    if (lang === 'rust') return rustMarks(state, from, to)
    if (lang === 'go') return goMarks(state, from, to)
  }
  const out: Mark[] = []
  const cache = new Map<number, Set<string>>()
  const text = (node: SyntaxNode) => state.sliceDoc(node.from, node.to)
  syntaxTree(state).iterate({
    from,
    to,
    enter(ref) {
      const name = ref.name
      if (name === 'BlockComment') {
        const body = state.sliceDoc(ref.from, ref.to)
        if (body.startsWith('/**') && !body.startsWith('/**/')) docMarks(body, ref.from, out)
        return false
      }
      if (name === 'String' || name === 'LineComment' || name === 'TemplateString') return false
      if (name === 'VueAttributeName') {
        out.push({ from: ref.from, to: ref.to, tag: directiveTag })
        return
      }
      if (name === 'Identifier' && ref.node.parent?.name === 'Attribute') {
        out.push({ from: ref.from, to: ref.to, tag: directiveTag })
        return
      }
      const node = ref.node
      const parent = node.parent?.name ?? ''
      if (name === 'VariableName') {
        const own = text(node)
        if (own === '$this') {
          out.push({ from: ref.from, to: ref.to, tag: selfTag })
          return
        }
        // A static property (`static::$count`) or a member named by a
        // variable (`$a->$b`) is not a local; the object a member is read
        // from (`$rates->plain()`) is.
        if (parent === 'ClassMemberName' || (parent === 'MemberExpression' && node.prevSibling)) return
        if (parent === 'Parameter' || boundBy(node, own, state, cache)) {
          out.push({ from: ref.from, to: ref.to, tag: parameterTag })
        } else if (ALL_CAPS.test(own)) out.push({ from: ref.from, to: ref.to, tag: constantTag })
        return
      }
      if (name === 'VariableDefinition') {
        const own = text(node)
        if (node.parent && (parent === 'ParamList' || /Pattern/.test(parent)) && insideParams(node)) {
          out.push({ from: ref.from, to: ref.to, tag: parameterTag })
        } else if (ALL_CAPS.test(own)) out.push({ from: ref.from, to: ref.to, tag: constantTag })
        return
      }
      if (name === 'PropertyName' || name === 'PropertyDefinition') {
        if (ALL_CAPS.test(text(node))) out.push({ from: ref.from, to: ref.to, tag: constantTag })
        return
      }
      if (name === 'Name') {
        const own = text(node)
        // `self::`, `static::`, `parent::`.
        if (parent === 'ScopedExpression' && SELF_NAMES.has(own.toLowerCase()) && !node.prevSibling) {
          out.push({ from: ref.from, to: ref.to, tag: selfTag })
          return
        }
        if (
          (parent === 'ScopedExpression' && !node.prevSibling) ||
          parent === 'NewExpression' ||
          parent === 'BaseClause' ||
          parent === 'ClassInterfaceClause' ||
          parent === 'Attribute'
        ) {
          out.push({ from: ref.from, to: ref.to, tag: classRefTag })
          return
        }
        // `const TAX = 21`, `Invoice::TAX`, `case One`, `PHP_EOL`.
        if (parent === 'EnumCase' || (parent === 'VariableDeclarator' && node.parent?.parent?.name === 'ConstDeclaration')) {
          out.push({ from: ref.from, to: ref.to, tag: constantTag })
          return
        }
        const call = parent === 'ClassMemberName' && node.parent?.parent?.parent?.name === 'CallExpression'
        if (!call && ALL_CAPS.test(own) && parent !== 'NamedType' && parent !== 'QualifiedName') {
          out.push({ from: ref.from, to: ref.to, tag: constantTag })
        }
      }
    }
  })
  return out
}

/** Whether a definition is a parameter's own, not a name in a default value. */
function insideParams(node: SyntaxNode) {
  for (let up = node.parent; up; up = up.parent) {
    if (up.name === 'ParamList') return true
    if (!/Pattern|PatternProperty/.test(up.name)) return false
  }
  return false
}

function build(view: EditorView): DecorationSet {
  const state = view.state
  const ranges: Range<Decoration>[] = []
  const seen = new Set<string>()
  const classes = new Map<Tag, string | null>()
  // Only where the theme has a colour for the tag itself: one it would only
  // colour as the tag's parent (a parameter as any variable) would paint
  // over what the grammar said with something less exact.
  const classOf = (tag: Tag) => {
    if (!classes.has(tag)) {
      const own = highlightingFor(state, [tag])
      const parent = tag.set[1]
      classes.set(tag, own && (!parent || own !== highlightingFor(state, [parent])) ? own : null)
    }
    return classes.get(tag)!
  }
  for (const { from, to } of view.visibleRanges) {
    for (const mark of semanticMarks(state, from, to)) {
      const cls = classOf(mark.tag)
      // A node reaching across two of the visible ranges is met in both.
      const key = `${mark.from}:${mark.to}:${cls}`
      if (!cls || mark.to <= mark.from || seen.has(key)) continue
      seen.add(key)
      ranges.push(Decoration.mark({ class: cls }).range(mark.from, mark.to))
    }
  }
  return Decoration.set(ranges, true)
}

/**
 * The marks, for what is on screen. Below the syntax colours in precedence,
 * which puts their spans inside the grammar's, so their colour is the one
 * that shows.
 */
export const semanticColours: Extension = Prec.lowest(
  ViewPlugin.fromClass(
    class {
      decorations: DecorationSet
      constructor(view: EditorView) {
        this.decorations = build(view)
      }
      update(update: ViewUpdate) {
        if (
          update.docChanged ||
          update.viewportChanged ||
          syntaxTree(update.state) !== syntaxTree(update.startState) ||
          update.transactions.some((tr) => tr.reconfigured)
        ) {
          this.decorations = build(update.view)
        }
      }
    },
    { decorations: (plugin) => plugin.decorations }
  )
)

// --- Rust ------------------------------------------------------------------------------

/** The enum variants every Rust file has without a `use`. */
const PRELUDE_VARIANTS = new Set(['Some', 'None', 'Ok', 'Err'])

const PRIMITIVES = new Set([
  'bool', 'char', 'str', 'u8', 'u16', 'u32', 'u64', 'u128', 'usize', 'i8', 'i16', 'i32', 'i64', 'i128', 'isize',
  'f32', 'f64'
])

/**
 * The macros whose first string is a format string: the standard library's,
 * `log`'s and `tracing`'s, `anyhow`'s and `thiserror`'s.
 */
const FORMAT_MACROS = new Set([
  'println', 'print', 'eprintln', 'eprint', 'format', 'format_args', 'write', 'writeln', 'panic', 'assert',
  'assert_eq', 'assert_ne', 'debug_assert', 'debug_assert_eq', 'debug_assert_ne', 'unreachable', 'todo',
  'unimplemented', 'info', 'warn', 'error', 'debug', 'trace', 'log', 'bail', 'anyhow', 'ensure', 'format_err',
  'eyre', 'span'
])

const RUST_FUNCTIONS = new Set(['FunctionItem', 'ClosureExpression'])
const GENERIC_OWNERS = new Set(['FunctionItem', 'ImplItem', 'StructItem', 'EnumItem', 'TraitItem', 'TypeItem', 'UnionItem'])
const PASCAL = /^[A-Z][A-Za-z0-9]*[a-z][A-Za-z0-9]*$|^[A-Z]$/

/** The names a Rust function's or closure's parameters bind. */
function rustParameters(fn: SyntaxNode, state: EditorState, cache: Map<number, Set<string>>): Set<string> {
  const known = cache.get(fn.from)
  if (known) return known
  const names = new Set<string>()
  const list = fn.getChild('ParamList')
  if (list) {
    for (let param = list.firstChild; param; param = param.nextSibling) {
      if (param.name !== 'Parameter') continue
      const walk = (node: SyntaxNode) => {
        for (let child = node.firstChild; child; child = child.nextSibling) {
          if (child.name === 'BoundIdentifier') names.add(state.sliceDoc(child.from, child.to))
          else if (/Pattern$/.test(child.name) || child.name === 'FieldPatternList') walk(child)
        }
      }
      walk(param)
    }
  }
  cache.set(fn.from, names)
  return names
}

/** The generic parameters of the items around a node. */
function rustGenerics(node: SyntaxNode, state: EditorState, cache: Map<number, Set<string>>): Set<string> {
  const all = new Set<string>()
  for (let up: SyntaxNode | null = node.parent; up; up = up.parent) {
    if (!GENERIC_OWNERS.has(up.name)) continue
    let own = cache.get(up.from)
    if (!own) {
      own = new Set<string>()
      const list = up.getChild('TypeParamList')
      for (let param = list?.firstChild ?? null; param; param = param.nextSibling) {
        const id = param.name === 'TypeIdentifier' ? param : param.getChild('TypeIdentifier')
        if (id && param.name !== 'Lifetime') own.add(state.sliceDoc(id.from, id.to))
      }
      cache.set(up.from, own)
    }
    for (const name of own) all.add(name)
  }
  return all
}

/** The tokens of a format string: `{}`, `{name}`, `{0:>8.2}`, not `{{`. */
function formatMarks(text: string, from: number, out: Mark[]) {
  const found = /\{\{|\}\}|\{[^{}"\\]*\}/g
  for (let match = found.exec(text); match; match = found.exec(text)) {
    if (match[0] === '{{' || match[0] === '}}') continue
    out.push({ from: from + match.index, to: from + match.index + match[0].length, tag: formatTag })
  }
}

/** A `///` or `//!` line: the comment, its `code`, a `# Heading`, a fenced block's lines. */
function rustDocMarks(text: string, from: number, fence: { open: boolean }, out: Mark[]) {
  out.push({ from, to: from + text.length, tag: docCommentTag })
  const body = /^\/\/[/!] ?/.exec(text)?.[0].length ?? 3
  const rest = text.slice(body)
  if (/^\s*```/.test(rest)) {
    fence.open = !fence.open
    return
  }
  if (fence.open) {
    if (rest.trim()) out.push({ from: from + body, to: from + text.length, tag: docCodeTag })
    return
  }
  const heading = /^#{1,6}\s+\S.*$/.exec(rest)
  if (heading) {
    out.push({ from: from + body, to: from + text.length, tag: docHeadingTag })
    return
  }
  const code = /`[^`]+`/g
  for (let match = code.exec(rest); match; match = code.exec(rest)) {
    out.push({ from: from + body + match.index, to: from + body + match.index + match[0].length, tag: docCodeTag })
  }
}

/** Whether a node is inside the arguments of an attribute (`derive(…)`). */
function inAttributeArguments(node: SyntaxNode) {
  for (let up = node.parent; up; up = up.parent) {
    if (up.name === 'ParenthesizedTokens' && up.parent?.name === 'MetaItem') return true
    if (up.name === 'Attribute' || up.name === 'Block') return false
  }
  return false
}

/** What a capitalised name is where it stands: a variant, a constant, a type. */
function capitalised(own: string): Tag | null {
  if (ALL_CAPS.test(own)) return constantTag
  if (PRELUDE_VARIANTS.has(own)) return enumMemberTag
  if (own === 'Self') return selfTag
  if (PASCAL.test(own)) return classRefTag
  return null
}

export function rustMarks(state: EditorState, from: number, to: number): Mark[] {
  const out: Mark[] = []
  const params = new Map<number, Set<string>>()
  const generics = new Map<number, Set<string>>()
  const text = (node: SyntaxNode) => state.sliceDoc(node.from, node.to)
  const fence = { open: false }
  let lastDocLine = -2
  syntaxTree(state).iterate({
    from,
    to,
    enter(ref) {
      const name = ref.name
      const node = ref.node
      const parent = node.parent?.name ?? ''
      if (name === 'LineComment') {
        const own = text(node)
        const line = state.doc.lineAt(node.from).number
        if (line !== lastDocLine + 1) fence.open = false
        if ((own.startsWith('///') && !own.startsWith('////')) || own.startsWith('//!')) {
          rustDocMarks(own, node.from, fence, out)
          lastDocLine = line
        }
        return false
      }
      if (name === 'BlockComment') {
        const own = text(node)
        if ((own.startsWith('/**') && !own.startsWith('/**/')) || own.startsWith('/*!')) {
          out.push({ from: node.from, to: node.to, tag: docCommentTag })
        }
        return false
      }
      if (name === 'String' || name === 'RawString') {
        // The first string a format macro is given.
        const tokens = node.parent
        const macro = tokens?.parent
        if (tokens && macro?.name === 'MacroInvocation') {
          const callee = macro.firstChild
          const macroName = callee ? text(callee).split('::').pop() ?? '' : ''
          let first: SyntaxNode | null = tokens.firstChild
          while (first && first.name !== 'String' && first.name !== 'RawString') first = first.nextSibling
          if (FORMAT_MACROS.has(macroName) && first && first.from === node.from) {
            formatMarks(text(node), node.from, out)
          }
        }
        return false
      }
      if (name === 'Attribute' || name === 'InnerAttribute') {
        const own = text(node)
        const open = own.indexOf('[')
        if (own.startsWith('#') && open >= 0) out.push({ from: node.from, to: node.from + open + 1, tag: attributeTag })
        if (own.endsWith(']')) out.push({ from: node.to - 1, to: node.to, tag: attributeTag })
        return
      }
      if (name === 'TryExpression') {
        if (state.sliceDoc(node.to - 1, node.to) === '?') out.push({ from: node.to - 1, to: node.to, tag: tryTag })
        return
      }
      if (name === 'ScopeIdentifier') {
        const own = text(node)
        const tag = own === 'Self' ? selfTag : PASCAL.test(own) || own.length === 1 && /[A-Z]/.test(own) ? classRefTag : null
        if (tag) out.push({ from: node.from, to: node.to, tag })
        return
      }
      if (name === 'TypeIdentifier') {
        const own = text(node)
        let tag: Tag | null = null
        if (own === 'Self') tag = selfTag
        else if (PRIMITIVES.has(own)) tag = primitiveTag
        else if ((parent === 'TuplePattern' || parent === 'StructPattern') && PRELUDE_VARIANTS.has(own)) tag = enumMemberTag
        else if (
          parent === 'ScopedTypeIdentifier' &&
          !node.nextSibling &&
          /^(TuplePattern|StructPattern)$/.test(node.parent?.parent?.name ?? '')
        ) {
          tag = enumMemberTag
        } else if (!/TypeParamList|TypeParameter$/.test(parent) && rustGenerics(node, state, generics).has(own)) {
          tag = typeParamTag
        }
        if (tag) out.push({ from: node.from, to: node.to, tag })
        return
      }
      if (name === 'BoundIdentifier') {
        const own = text(node)
        if (/^(UseList|UseAsClause|ScopedIdentifier)$/.test(parent)) {
          const tag = capitalised(own)
          if (tag) out.push({ from: node.from, to: node.to, tag })
          return
        }
        // `None =>`, `Some(x)` taken apart: a variant, not a binding.
        if (/^[A-Z]/.test(own) && parent !== 'ConstItem' && parent !== 'StaticItem' && parent !== 'FunctionItem') {
          const tag = capitalised(own)
          if (tag && tag !== classRefTag) out.push({ from: node.from, to: node.to, tag })
        }
        return
      }
      if (name === 'Identifier') {
        const own = text(node)
        // `derive(Debug, Clone)`: the derives are types; the attribute's own
        // path is the grammar's.
        if (inAttributeArguments(node)) {
          if (PASCAL.test(own)) out.push({ from: node.from, to: node.to, tag: classRefTag })
          return
        }
        if (parent === 'MetaItem' || node.parent?.parent?.name === 'MetaItem') return
        if (parent === 'MacroInvocation' || parent === 'MacroDefinition' || parent === 'EnumVariant') return
        if (parent === 'ScopedIdentifier' && node.parent?.parent?.name === 'MacroInvocation') return
        if (parent === 'ScopedIdentifier' && !node.nextSibling) {
          // `Shape::Circle`, `Option::None`, `Rates::LIMIT`.
          if (ALL_CAPS.test(own)) out.push({ from: node.from, to: node.to, tag: constantTag })
          else if (/^[A-Z]/.test(own)) out.push({ from: node.from, to: node.to, tag: enumMemberTag })
          return
        }
        if (/^[A-Z]/.test(own)) {
          const tag = capitalised(own)
          if (tag) out.push({ from: node.from, to: node.to, tag })
          return
        }
        if (parent === 'UseAsClause' || parent === 'UseList') return
        for (let up = node.parent; up; up = up.parent) {
          if (!RUST_FUNCTIONS.has(up.name)) continue
          if (rustParameters(up, state, params).has(own)) {
            out.push({ from: node.from, to: node.to, tag: parameterTag })
            break
          }
          if (up.name === 'FunctionItem') break
        }
      }
    }
  })
  return out
}

// --- Go --------------------------------------------------------------------------------

/** The types every Go file has without an import. */
const GO_PRIMITIVES = new Set([
  'bool', 'byte', 'rune', 'string', 'error', 'any', 'comparable', 'int', 'int8', 'int16', 'int32', 'int64', 'uint',
  'uint8', 'uint16', 'uint32', 'uint64', 'uintptr', 'float32', 'float64', 'complex64', 'complex128'
])

/**
 * The calls whose first string is a format string: `fmt`'s, `log`'s, the
 * testing package's, and the `…f` methods of the common loggers.
 */
const GO_FORMAT_CALLS = new Set([
  'Printf', 'Sprintf', 'Fprintf', 'Errorf', 'Appendf', 'Fatalf', 'Panicf', 'Logf', 'Skipf', 'Infof', 'Warnf',
  'Warningf', 'Errorf', 'Debugf', 'Tracef', 'Noticef', 'Criticalf', 'Scanf', 'Sscanf', 'Fscanf', 'Wrapf'
])

const GO_FUNCTIONS = new Set(['FunctionDecl', 'MethodDecl', 'FunctionLiteral'])
const GO_GENERIC_OWNERS = new Set(['FunctionDecl', 'MethodDecl', 'TypeSpec'])

/**
 * The name a package is used by in code, from its import path:
 * `github.com/a/b` is `b`, `…/v2` is the folder before it, `yaml.v3` is
 * `yaml`, and `go-redis` is also `redis`, as such packages usually call
 * themselves. Every guess is kept: a wrong one only colours a name that is
 * not used.
 */
export function goPackageNames(path: string): string[] {
  const parts = path.split('/').filter(Boolean)
  let last = parts.pop() ?? ''
  if (/^v\d+$/.test(last) && parts.length) last = parts.pop()!
  const out = new Set<string>([last])
  const bare = last.replace(/\.v\d+$/, '')
  out.add(bare)
  const trimmed = bare.replace(/^go-/, '').replace(/[-.]go$/, '')
  out.add(trimmed)
  out.add(trimmed.replace(/[-.]/g, ''))
  out.add(trimmed.replace(/[-.]/g, '_'))
  return [...out].filter((name) => /^[A-Za-z_]\w*$/.test(name))
}

/** The names the file's imports bring in, by the name code uses. */
function goImports(state: EditorState): Set<string> {
  const names = new Set<string>()
  const top = syntaxTree(state).topNode
  for (let decl = top.firstChild; decl; decl = decl.nextSibling) {
    if (decl.name === 'PackageClause' || decl.name === 'LineComment' || decl.name === 'BlockComment') continue
    if (decl.name !== 'ImportDecl') break
    const specs: SyntaxNode[] = []
    for (let child = decl.firstChild; child; child = child.nextSibling) {
      if (child.name === 'ImportSpec') specs.push(child)
      else if (child.name === 'SpecList') for (let spec = child.firstChild; spec; spec = spec.nextSibling) {
        if (spec.name === 'ImportSpec') specs.push(spec)
      }
    }
    for (const spec of specs) {
      const alias = spec.getChild('DefName')
      const path = spec.getChild('String')
      if (alias) {
        const own = state.sliceDoc(alias.from, alias.to)
        if (own !== '_') names.add(own)
      } else if (path) {
        for (const name of goPackageNames(state.sliceDoc(path.from + 1, path.to - 1))) names.add(name)
      }
    }
  }
  return names
}

/** The names a Go function's parameters, receiver and named results bind. */
function goParameters(fn: SyntaxNode, state: EditorState, cache: Map<number, Set<string>>): Set<string> {
  const known = cache.get(fn.from)
  if (known) return known
  const names = new Set<string>()
  for (let list = fn.firstChild; list; list = list.nextSibling) {
    if (list.name === 'Block') break
    if (list.name !== 'Parameters') continue
    for (let param = list.firstChild; param; param = param.nextSibling) {
      if (param.name !== 'Parameter') continue
      for (let child = param.firstChild; child; child = child.nextSibling) {
        if (child.name === 'DefName') names.add(state.sliceDoc(child.from, child.to))
      }
    }
  }
  cache.set(fn.from, names)
  return names
}

/** The type parameters a `TypeParams` list declares, not their constraints. */
function typeParamsOf(list: SyntaxNode, state: EditorState, into: Set<string>) {
  for (let param = list.firstChild; param; param = param.nextSibling) {
    if (param.name !== 'TypeParam') continue
    // The last name is the constraint (`K comparable`), unless it is the only one.
    const last = param.lastChild
    for (let child = param.firstChild; child; child = child.nextSibling) {
      if (child.name !== 'TypeName') continue
      if (last && child.from === last.from && child.from !== param.from) continue
      into.add(state.sliceDoc(child.from, child.to))
    }
  }
}

/** The generic parameters of the declarations around a node, a method's receiver's too. */
function goGenerics(node: SyntaxNode, state: EditorState, cache: Map<number, Set<string>>): Set<string> {
  const all = new Set<string>()
  for (let up: SyntaxNode | null = node; up; up = up.parent) {
    if (!GO_GENERIC_OWNERS.has(up.name)) continue
    let own = cache.get(up.from)
    if (!own) {
      own = new Set<string>()
      const list = up.getChild('TypeParams')
      if (list) typeParamsOf(list, state, own)
      // `func (b *Box[T]) Get() T`: the receiver names the type's parameters.
      const receiver = up.name === 'MethodDecl' ? up.getChild('Parameters') : null
      receiver?.toTree().iterate({
        enter(ref) {
          if (ref.name === 'TypeArgs') {
            for (let arg = ref.node.firstChild; arg; arg = arg.nextSibling) {
              if (arg.name === 'TypeName') {
                own!.add(state.sliceDoc(receiver.from + arg.from, receiver.from + arg.to))
              }
            }
          }
        }
      })
      cache.set(up.from, own)
    }
    for (const name of own) all.add(name)
  }
  return all
}

/** `%v`, `%-8.2f`, `%[1]d`, `%%` in a format string. */
function goFormatMarks(text: string, from: number, out: Mark[]) {
  const verb = /%(?:%|[-+# 0]*(?:\[\d+\])?(?:\d+|\*)?(?:\.(?:\d+|\*)?)?(?:\[\d+\])?[a-zA-Z])/g
  for (let match = verb.exec(text); match; match = verb.exec(text)) {
    out.push({ from: from + match.index, to: from + match.index + match[0].length, tag: formatTag })
  }
}

/** `\n`, `\x41`, `é`, `\101` in an interpreted string or a rune. */
function goEscapeMarks(text: string, from: number, out: Mark[]) {
  const escape = /\\(?:[abfnrtv\\'"]|x[0-9a-fA-F]{2}|u[0-9a-fA-F]{4}|U[0-9a-fA-F]{8}|[0-7]{3})/g
  for (let match = escape.exec(text); match; match = escape.exec(text)) {
    out.push({ from: from + match.index, to: from + match.index + match[0].length, tag: escapeTag })
  }
}

/** `json:"name,omitempty" db:"name"`: the keys of a struct tag. */
function goStructTagMarks(text: string, from: number, out: Mark[]) {
  const key = /(^|[\s`])([A-Za-z_][\w.-]*):"/g
  for (let match = key.exec(text); match; match = key.exec(text)) {
    const start = match.index + match[1]!.length
    out.push({ from: from + start, to: from + start + match[2]!.length, tag: attributeTag })
  }
}

/** The name a call is made by: `Printf` in `fmt.Printf(…)`, `log` in `log(…)`. */
function goCallee(call: SyntaxNode, state: EditorState): string {
  let callee = call.firstChild
  if (callee?.name === 'ParameterizedExpr') callee = callee.firstChild
  if (!callee) return ''
  if (callee.name === 'VariableName') return state.sliceDoc(callee.from, callee.to)
  if (callee.name === 'SelectorExpr') {
    const field = callee.lastChild
    return field?.name === 'FieldName' ? state.sliceDoc(field.from, field.to) : ''
  }
  return ''
}

export function goMarks(state: EditorState, from: number, to: number): Mark[] {
  const out: Mark[] = []
  const params = new Map<number, Set<string>>()
  const generics = new Map<number, Set<string>>()
  const imports = goImports(state)
  const text = (node: SyntaxNode) => state.sliceDoc(node.from, node.to)
  /** Whether a parameter of a function around the node is called `own`. */
  const isParameter = (node: SyntaxNode, own: string) => {
    for (let up = node.parent; up; up = up.parent) {
      if (GO_FUNCTIONS.has(up.name) && goParameters(up, state, params).has(own)) return true
    }
    return false
  }
  syntaxTree(state).iterate({
    from,
    to,
    enter(ref) {
      const name = ref.name
      const node = ref.node
      const parent = node.parent?.name ?? ''
      if (name === 'LineComment' || name === 'BlockComment') return false
      if (name === 'String' || name === 'Rune') {
        const own = text(node)
        if (own.startsWith('`')) {
          if (parent === 'FieldDecl') goStructTagMarks(own, node.from, out)
        } else {
          goEscapeMarks(own, node.from, out)
        }
        if (name === 'String' && parent === 'Arguments' && node.parent?.parent?.name === 'CallExpr') {
          // The format string: the first string among the first two arguments
          // (`Fprintf(w, "…")`).
          const call = node.parent.parent
          if (GO_FORMAT_CALLS.has(goCallee(call, state))) {
            let seen = 0
            for (let arg = node.parent.firstChild; arg; arg = arg.nextSibling) {
              if (arg.name === '(' || arg.name === ',') continue
              if (arg.name === 'String') {
                if (arg.from === node.from) goFormatMarks(own, node.from, out)
                break
              }
              if (++seen >= 2) break
            }
          }
        }
        return false
      }
      if (name === 'TypeName') {
        const own = text(node)
        if (parent === 'QualifiedType') return
        if (GO_PRIMITIVES.has(own) && !goGenerics(node, state, generics).has(own)) {
          out.push({ from: node.from, to: node.to, tag: primitiveTag })
        } else if (goGenerics(node, state, generics).has(own)) {
          out.push({ from: node.from, to: node.to, tag: typeParamTag })
        }
        return
      }
      if (name === 'DefName') {
        const own = text(node)
        if (ALL_CAPS.test(own) && parent !== 'TypeSpec') out.push({ from: node.from, to: node.to, tag: constantTag })
        return
      }
      if (name === 'VariableName') {
        const own = text(node)
        if (own === 'iota') {
          out.push({ from: node.from, to: node.to, tag: constantTag })
          return
        }
        if (parent === 'Key') return
        // `pkg.Name`: the package, unless a parameter has its name.
        if (parent === 'SelectorExpr' && !node.prevSibling && imports.has(own) && !isParameter(node, own)) {
          out.push({ from: node.from, to: node.to, tag: moduleTag })
          return
        }
        // `string(b)`, `[]byte(s)`: a conversion names a type.
        if (parent === 'CallExpr' && !node.prevSibling && GO_PRIMITIVES.has(own)) {
          out.push({ from: node.from, to: node.to, tag: primitiveTag })
          return
        }
        if (isParameter(node, own)) {
          out.push({ from: node.from, to: node.to, tag: parameterTag })
          return
        }
        if (ALL_CAPS.test(own)) out.push({ from: node.from, to: node.to, tag: constantTag })
        return
      }
      if (name === 'FieldName' && parent === 'SelectorExpr') {
        // `http.StatusOK`, `math.MAX_X`: a package's constant.
        const own = text(node)
        if (ALL_CAPS.test(own)) out.push({ from: node.from, to: node.to, tag: constantTag })
      }
    }
  })
  return out
}
