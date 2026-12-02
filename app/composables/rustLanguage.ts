import { LanguageSupport } from '@codemirror/language'
import { rustLanguage } from '@codemirror/lang-rust'
import { snippetCompletion, type Completion } from '@codemirror/autocomplete'
import { styleTags, tags as t } from '@lezer/highlight'
import {
  attributeTag,
  constantTag,
  enumMemberTag,
  lifetimeTag,
  moduleTag,
  parameterTag,
  selfTag,
  typeParamTag,
  useNameTag
} from './editorSemantics'

/**
 * Rust for the editor: `@codemirror/lang-rust` with the colours RustRover
 * gives that the package's own highlighting leaves out. These go by the
 * shape of the tree alone, so the sticky lines, the hover and the search
 * preview get them too; what needs the text of a name (a capital, a
 * parameter's use, a format string) is in `editorSemantics.ts`.
 *
 * - `Type::func(` and `module::func(` are calls, as `func(` already was.
 * - Path segments before `::` are modules, not types (`editorSemantics.ts`
 *   turns the capitalised ones back into types).
 * - `#[name]` and `#[a::name]` are attributes; `foo!` and `macro_rules!`
 *   are macros, with the package's own tag.
 * - Lifetimes, generic parameters, enum variants where they are declared,
 *   constants and statics where they are declared, parameters.
 * - `self`, `Self`, `crate` and `super` alike, as the language's own names.
 * - A name in a `use` line is left plain here: whether it is a type, a
 *   module or a function is the text's to say.
 */
const rustColours = styleTags({
  'CallExpression/ScopedIdentifier/Identifier': t.function(t.variableName),
  'CallExpression/GenericFunction/Identifier CallExpression/GenericFunction/ScopedIdentifier/Identifier': t.function(
    t.variableName
  ),
  'CallExpression/GenericFunction/FieldExpression/FieldIdentifier': t.function(t.propertyName),
  ScopeIdentifier: moduleTag,
  'MetaItem/Identifier MetaItem/ScopedIdentifier/Identifier': attributeTag,
  'MacroDefinition/Identifier': t.definition(t.macroName),
  Lifetime: lifetimeTag,
  'TypeParamList/TypeIdentifier ConstrainedTypeParameter/TypeIdentifier OptionalTypeParameter/TypeIdentifier':
    typeParamTag,
  'EnumVariant/Identifier': enumMemberTag,
  'ConstItem/BoundIdentifier StaticItem/BoundIdentifier': constantTag,
  'Parameter/BoundIdentifier': parameterTag,
  'crate super self': selfTag,
  'UseList/BoundIdentifier UseAsClause/Identifier UseAsClause/BoundIdentifier UseDeclaration/ScopedIdentifier/BoundIdentifier UseAsClause/ScopedIdentifier/Identifier UseList/ScopedIdentifier/BoundIdentifier UseList/ScopedIdentifier/Identifier':
    useNameTag
})

/** The words of the language, and the blocks typed all day, as snippets. */
export const RUST_COMPLETIONS: Completion[] = [
  ...[
    'as', 'async', 'await', 'break', 'const', 'continue', 'crate', 'dyn', 'else', 'enum', 'extern', 'false',
    'fn', 'for', 'if', 'impl', 'in', 'let', 'loop', 'match', 'mod', 'move', 'mut', 'pub', 'ref', 'return',
    'self', 'Self', 'static', 'struct', 'super', 'trait', 'true', 'type', 'unsafe', 'use', 'where', 'while'
  ].map((label): Completion => ({ label, type: 'keyword' })),
  ...[
    'println', 'print', 'eprintln', 'format', 'vec', 'panic', 'assert', 'assert_eq', 'assert_ne', 'debug_assert',
    'write', 'writeln', 'matches', 'todo', 'unimplemented', 'unreachable', 'dbg'
  ].map((name) => snippetCompletion(`${name}!(\${})`, { label: `${name}!`, type: 'function', detail: 'macro' })),
  snippetCompletion('fn ${name}(${}) {\n\t${}\n}', { label: 'fn', detail: 'function', type: 'keyword' }),
  snippetCompletion('pub fn ${name}(${}) {\n\t${}\n}', { label: 'pub fn', detail: 'public function', type: 'keyword' }),
  snippetCompletion('impl ${Type} {\n\t${}\n}', { label: 'impl', detail: 'impl block', type: 'keyword' }),
  snippetCompletion('impl ${Trait} for ${Type} {\n\t${}\n}', { label: 'impl for', detail: 'trait impl', type: 'keyword' }),
  snippetCompletion('struct ${Name} {\n\t${}\n}', { label: 'struct', detail: 'struct', type: 'keyword' }),
  snippetCompletion('enum ${Name} {\n\t${}\n}', { label: 'enum', detail: 'enum', type: 'keyword' }),
  snippetCompletion('trait ${Name} {\n\t${}\n}', { label: 'trait', detail: 'trait', type: 'keyword' }),
  snippetCompletion('match ${value} {\n\t${pattern} => ${},\n}', { label: 'match', detail: 'match', type: 'keyword' }),
  snippetCompletion('if let Some(${x}) = ${value} {\n\t${}\n}', { label: 'if let', detail: 'if let Some', type: 'keyword' }),
  snippetCompletion('while let Some(${x}) = ${value} {\n\t${}\n}', { label: 'while let', detail: 'while let Some', type: 'keyword' }),
  snippetCompletion('for ${item} in ${items} {\n\t${}\n}', { label: 'for', detail: 'for loop', type: 'keyword' }),
  snippetCompletion('#[derive(${Debug, Clone})]', { label: 'derive', detail: '#[derive(…)]', type: 'keyword' }),
  snippetCompletion('#[test]\nfn ${name}() {\n\t${}\n}', { label: 'test', detail: '#[test] fn', type: 'keyword' }),
  snippetCompletion('#[cfg(test)]\nmod tests {\n\tuse super::*;\n\n\t${}\n}', { label: 'tests', detail: 'test module', type: 'keyword' })
]

/** Rust, with the colours above and the keywords for the list. */
export function rust(): LanguageSupport {
  const language = rustLanguage.configure({ props: [rustColours] })
  return new LanguageSupport(language, [rustLanguage.data.of({ autocomplete: RUST_COMPLETIONS })])
}
