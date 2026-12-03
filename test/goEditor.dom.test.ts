// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { EditorState } from '@codemirror/state'
import { EditorView } from '@codemirror/view'
import { ensureSyntaxTree, syntaxTree } from '@codemirror/language'
import { getStyleTags, tags as t, type Tag } from '@lezer/highlight'
import { basics, editorLanguage } from '~/composables/useCodeMirror'
import { crumbsAt } from '~/composables/editorStructure'
import {
  attributeTag,
  constantTag,
  escapeTag,
  formatTag,
  goPackageNames,
  moduleTag,
  parameterTag,
  primitiveTag,
  semanticMarks,
  typeParamTag
} from '~/composables/editorSemantics'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

/**
 * Go in the editor: the colours GoLand gives that the grammar alone does not
 * (goLanguage.ts, editorSemantics.ts), and the structure under the caret.
 */

const GO = `package handlers

import (
	"fmt"
	"github.com/romsar/inertia-go"
	"gopkg.in/yaml.v3"
	web "example.com/app/http"
	"example.com/app/models/v2"
)

const MAX_DAYS = 7

type WeekQuery struct {
	Week string \`query:"week" json:"week,omitempty"\`
}

type Speaker interface {
	Speak(x int) string
}

func Index(r *web.Request) *web.Response {
	var query WeekQuery
	if err := r.QueryInto(&query); err != nil {
		return web.Fail(err)
	}
	user := models.CurrentUser(r)
	entries, err := models.Related[models.TimeEntry](user, "time").
		OrderByDesc("id").
		Get(r)
	fmt.Printf("%-8.2f %v %% days\\n", len(entries), err)
	b := []byte(string(yaml.Marker))
	ch := make(chan int)
	return inertia.Render("Index", inertia.Props{"b": b, "ch": ch, "n": iota})
}

func (s *Box[T]) Get(fallback T) T {
	keep := func(v T) T { return v }
	return keep(fallback)
}

func Map[K comparable, V any](m map[K]V) int { return len(m) }
`

let views: EditorView[] = []

afterEach(() => {
  for (const view of views) view.destroy()
  views = []
})

async function editor(doc: string) {
  const language = (await editorLanguage('handlers/index.go')) ?? []
  const view = new EditorView({ parent: document.body, state: EditorState.create({ doc, extensions: [basics(), language] }) })
  ensureSyntaxTree(view.state, view.state.doc.length, 5000)
  views.push(view)
  return view
}

function overlays(view: EditorView) {
  const marks = semanticMarks(view.state, 0, view.state.doc.length)
  return (text: string) =>
    marks.filter((one) => view.state.sliceDoc(one.from, one.to) === text).map((one) => one.tag as Tag)
}

function grammarTags(view: EditorView, text: string, skip = 1) {
  const node = syntaxTree(view.state).resolveInner(GO.indexOf(text) + skip, 1)
  return getStyleTags(node)?.tags ?? []
}

describe('Go colours', () => {
  it('paints method and package calls as calls, not as properties', async () => {
    const view = await editor(GO)
    expect(grammarTags(view, 'QueryInto')).toContain(t.function(t.propertyName))
    expect(grammarTags(view, 'Fail(')).toContain(t.function(t.propertyName))
    expect(grammarTags(view, 'OrderByDesc')).toContain(t.function(t.propertyName))
    expect(grammarTags(view, 'Related[')).toContain(t.function(t.propertyName))
    expect(grammarTags(view, 'make(')).toContain(t.function(t.variableName))
    // A field read stays a property.
    expect(grammarTags(view, 'Marker')).toContain(t.propertyName)
  })

  it('paints declarations: methods, fields, constants, parameters, packages', async () => {
    const view = await editor(GO)
    expect(grammarTags(view, 'Get(fallback')).toContain(t.function(t.definition(t.propertyName)))
    expect(grammarTags(view, 'Speak(')).toContain(t.function(t.definition(t.propertyName)))
    expect(grammarTags(view, 'Week string')).toContain(t.definition(t.propertyName))
    expect(grammarTags(view, 'MAX_DAYS')).toContain(constantTag)
    expect(grammarTags(view, 'r *web', 0)).toContain(parameterTag)
    expect(grammarTags(view, 'handlers')).toContain(moduleTag)
    expect(grammarTags(view, 'web.Request', 0)).toContain(moduleTag)
    expect(grammarTags(view, 'web "example', 0)).toContain(moduleTag)
  })

  it('tells imported packages apart from values by the import lines', async () => {
    const view = await editor(GO)
    const tagOf = overlays(view)
    // `web.Fail(` and `models.CurrentUser(`: packages. The `web.` in a type is the grammar's.
    expect(tagOf('web')).toContain(moduleTag)
    expect(tagOf('models')).toContain(moduleTag)
    expect(tagOf('fmt')).toEqual([moduleTag])
    expect(tagOf('inertia')).toContain(moduleTag)
    expect(tagOf('yaml')).toEqual([moduleTag])
    // A value is not.
    expect(tagOf('user')).toEqual([])
  })

  it('finds the name a package is used by from its path', () => {
    expect(goPackageNames('github.com/romsar/inertia-go')).toContain('inertia')
    expect(goPackageNames('gopkg.in/yaml.v3')).toContain('yaml')
    expect(goPackageNames('example.com/app/models/v2')).toContain('models')
    expect(goPackageNames('github.com/redis/go-redis/v9')).toContain('redis')
  })

  it('paints parameters where they are used, closures seeing the function’s', async () => {
    const view = await editor(GO)
    const tagOf = overlays(view)
    expect(tagOf('r')).toEqual([parameterTag, parameterTag, parameterTag])
    expect(tagOf('fallback')).toEqual([parameterTag])
    expect(tagOf('v')).toEqual([parameterTag])
  })

  it('paints built-in types, type parameters, constants and iota', async () => {
    const view = await editor(GO)
    const tagOf = overlays(view)
    expect(tagOf('string')).toEqual([primitiveTag, primitiveTag, primitiveTag])
    expect(tagOf('byte')).toEqual([primitiveTag])
    expect(tagOf('T')).toEqual([typeParamTag, typeParamTag, typeParamTag, typeParamTag, typeParamTag])
    expect(tagOf('K')).toEqual([typeParamTag, typeParamTag])
    expect(tagOf('comparable')).toEqual([primitiveTag])
    expect(tagOf('MAX_DAYS')).toEqual([constantTag])
    expect(tagOf('iota')).toEqual([constantTag])
  })

  it('picks out format verbs, escapes and struct tag keys', async () => {
    const view = await editor(GO)
    const tagOf = overlays(view)
    expect(tagOf('%-8.2f')).toEqual([formatTag])
    expect(tagOf('%v')).toEqual([formatTag])
    expect(tagOf('%%')).toEqual([formatTag])
    expect(tagOf('\\n')).toEqual([escapeTag])
    expect(tagOf('query')).toContain(attributeTag)
    expect(tagOf('json')).toEqual([attributeTag])
  })
})

describe('Go structure', () => {
  it('names methods by their receiver, and types by what they are', async () => {
    const view = await editor(GO)
    const crumbs = (text: string) => crumbsAt(view.state, GO.indexOf(text)).map((one) => `${one.kind}:${one.name}`)
    expect(crumbs('return keep')).toEqual(['method:Box.Get'])
    expect(crumbs('Week string')).toEqual(['class:WeekQuery'])
    expect(crumbs('Speak(x')).toEqual(['interface:Speaker'])
    expect(crumbs('ch := make')).toEqual(['function:Index'])
  })
})
