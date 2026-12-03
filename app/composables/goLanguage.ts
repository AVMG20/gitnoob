import { LanguageSupport } from '@codemirror/language'
import { goLanguage, localCompletionSource, snippets } from '@codemirror/lang-go'
import { completeFromList, ifNotIn, snippetCompletion, type Completion } from '@codemirror/autocomplete'
import { styleTags, tags as t } from '@lezer/highlight'
import { constantTag, moduleTag, parameterTag } from './editorSemantics'

/**
 * Go for the editor: `@codemirror/lang-go` with the colours GoLand gives that
 * the package's own highlighting leaves out. The package tags every name in
 * an expression a variable and every name after a `.` a property, so in most
 * themes a whole function body came out in one colour. These go by the shape
 * of the tree alone, so the sticky lines, the hover and the search preview
 * get them too; what needs the text (which names are imported packages, a
 * parameter's uses, a format string) is in `goMarks` in `editorSemantics.ts`.
 *
 * - `x.Method(` and `pkg.Func(` are calls, as `f(` already was, and so are
 *   generic calls (`Map[int](…)`), `make` and `new`.
 * - A method's name where it is declared is a function, in a `func (r T)`
 *   and in an interface.
 * - `pkg` in `pkg.Type` and the package's own name are modules.
 * - Constants where they are declared, parameters where they are declared,
 *   struct fields where they are declared and as keys of a literal.
 */
const goColours = styleTags({
  'CallExpr/SelectorExpr/FieldName': t.function(t.propertyName),
  'CallExpr/ParameterizedExpr/SelectorExpr/FieldName': t.function(t.propertyName),
  'CallExpr/ParameterizedExpr/VariableName': t.function(t.variableName),
  'make new': t.function(t.variableName),
  'MethodDecl/FieldName MethodElem/FieldName': t.function(t.definition(t.propertyName)),
  'FieldDecl/FieldName': t.definition(t.propertyName),
  'Key/VariableName': t.propertyName,
  'QualifiedType/VariableName PackageClause/DefName ImportSpec/DefName': moduleTag,
  'ConstSpec/DefName': constantTag,
  'Parameter/DefName': parameterTag
})

/** The words of the language, its built-in functions, and the blocks typed all day. */
export const GO_COMPLETIONS: Completion[] = [
  ...snippets,
  ...[
    'break', 'case', 'chan', 'const', 'continue', 'default', 'defer', 'else', 'fallthrough', 'for', 'func', 'go',
    'goto', 'if', 'import', 'interface', 'map', 'package', 'range', 'return', 'select', 'struct', 'switch', 'type',
    'var', 'true', 'false', 'nil', 'iota'
  ].map((label): Completion => ({ label, type: 'keyword' })),
  ...[
    'bool', 'byte', 'rune', 'string', 'error', 'any', 'comparable', 'int', 'int8', 'int16', 'int32', 'int64', 'uint',
    'uint8', 'uint16', 'uint32', 'uint64', 'uintptr', 'float32', 'float64', 'complex64', 'complex128'
  ].map((label): Completion => ({ label, type: 'type', detail: 'built-in' })),
  ...[
    'append', 'cap', 'clear', 'close', 'complex', 'copy', 'delete', 'imag', 'len', 'make', 'max', 'min', 'new',
    'panic', 'print', 'println', 'real', 'recover'
  ].map((name) => snippetCompletion(`${name}(\${})`, { label: name, type: 'function', detail: 'built-in' })),
  snippetCompletion('if err != nil {\n\treturn ${err}\n}', { label: 'iferr', detail: 'if err != nil', type: 'keyword' }),
  snippetCompletion('if err := ${call}; err != nil {\n\treturn ${err}\n}', {
    label: 'iferr :=',
    detail: 'if err := …; err != nil',
    type: 'keyword'
  }),
  snippetCompletion('for ${i}, ${v} := range ${items} {\n\t${}\n}', { label: 'forr', detail: 'for range', type: 'keyword' }),
  snippetCompletion('for ${i} := 0; ${i} < ${n}; ${i}++ {\n\t${}\n}', { label: 'fori', detail: 'for i loop', type: 'keyword' }),
  snippetCompletion('func main() {\n\t${}\n}', { label: 'main', detail: 'func main()', type: 'keyword' }),
  snippetCompletion('func Test${Name}(t *testing.T) {\n\t${}\n}', { label: 'test', detail: 'func TestX(t *testing.T)', type: 'keyword' }),
  snippetCompletion('type ${Name} struct {\n\t${}\n}', { label: 'struct', detail: 'type … struct', type: 'keyword' }),
  snippetCompletion('type ${Name} interface {\n\t${}\n}', { label: 'interface', detail: 'type … interface', type: 'keyword' }),
  snippetCompletion('switch ${value} {\ncase ${}:\n\t${}\n}', { label: 'switch', detail: 'switch', type: 'keyword' }),
  snippetCompletion('select {\ncase ${}:\n\t${}\n}', { label: 'select', detail: 'select', type: 'keyword' }),
  snippetCompletion('go func() {\n\t${}\n}()', { label: 'go func', detail: 'goroutine', type: 'keyword' }),
  snippetCompletion('defer func() {\n\t${}\n}()', { label: 'defer func', detail: 'deferred closure', type: 'keyword' })
]

/** Where the list offers nothing: in strings and comments, and on names being declared. */
const QUIET = ['String', 'LineComment', 'BlockComment', 'DefName', 'LabelName', 'FieldName', '.']

/** Go, with the colours above and the keywords for the list. */
export function go(): LanguageSupport {
  const language = goLanguage.configure({ props: [goColours] })
  return new LanguageSupport(language, [
    language.data.of({ autocomplete: ifNotIn(QUIET, completeFromList(GO_COMPLETIONS)) }),
    language.data.of({ autocomplete: localCompletionSource })
  ])
}
