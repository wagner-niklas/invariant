// CodeMirror with the app's look: the editor for SQL and SPARQL, and the view of a changed query.
import { autocompletion, closeCompletion, completionStatus } from '@codemirror/autocomplete';
import { PostgreSQL, sql } from '@codemirror/lang-sql';
import { StreamLanguage } from '@codemirror/language';
import { sparql } from '@codemirror/legacy-modes/mode/sparql';
import { unifiedMergeView } from '@codemirror/merge';
import { EditorState, Prec, StateEffect, StateField, type Extension } from '@codemirror/state';
import { Decoration, EditorView, keymap, ViewPlugin, type DecorationSet } from '@codemirror/view';
import { githubDarkInit, githubLightInit } from '@uiw/codemirror-theme-github';
import CodeMirror from '@uiw/react-codemirror';
import { useEffect, useMemo, useRef } from 'react';
import { completions } from '@/lib/completion';
import { useTheme } from '@/lib/theme';
import type { Vocabulary } from '@/lib/types';

const settings = { background: 'transparent', gutterBackground: 'transparent', gutterBorder: 'transparent', fontFamily: 'var(--font-mono)' };
const LIGHT = githubLightInit({ settings }), DARK = githubDarkInit({ settings });
const LOOK = EditorView.theme({
  '&': { fontSize: 'inherit' },
  '&.cm-focused': { outline: 'none' },
  '.cm-scroller': { lineHeight: '1.25rem', overscrollBehavior: 'contain' },
  '.cm-content': { padding: '0.5rem 0' },
  '.cm-gutters': { color: 'color-mix(in oklab, var(--muted-foreground) 70%, transparent)' },
  '.cm-activeLine, .cm-activeLineGutter': { backgroundColor: 'transparent' },
  '&.cm-focused .cm-activeLine, &.cm-focused .cm-activeLineGutter': { backgroundColor: 'color-mix(in oklab, var(--muted) 60%, transparent)' },
  '.cm-problem, .cm-note': { textDecoration: 'underline wavy 1px var(--destructive)', textUnderlineOffset: '3px', textDecorationSkipInk: 'none' },
  '.cm-note': { textDecorationColor: 'var(--warning)' },
  '.cm-completionDetail': { color: 'var(--muted-foreground)', fontStyle: 'normal', marginLeft: '1rem' },
  '.cm-placeholder': { color: 'var(--muted-foreground)', whiteSpace: 'pre-wrap' },
  '.cm-tooltip': { backgroundColor: 'var(--popover)', color: 'var(--popover-foreground)', border: '1px solid var(--border)', borderRadius: 'var(--radius)', boxShadow: '0 6px 24px rgb(0 0 0 / .12)', overflow: 'hidden' },
  '.cm-tooltip.cm-tooltip-autocomplete > ul': { fontFamily: 'var(--font-mono)', padding: '0.25rem', maxHeight: '15em' },
  '.cm-tooltip.cm-tooltip-autocomplete > ul > li': { padding: '0.2rem 0.5rem', borderRadius: 'calc(var(--radius) * 0.6)' },
  '.cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]': { backgroundColor: 'var(--accent)', color: 'var(--accent-foreground)' },
  '.cm-changedLine, &.cm-merge-b .cm-changedLine': { backgroundColor: 'color-mix(in oklab, var(--success) 12%, transparent) !important' },
  '.cm-deletedChunk': { backgroundColor: 'color-mix(in oklab, var(--destructive) 10%, transparent)' },
  '&.cm-merge-b .cm-changedText': { background: 'color-mix(in oklab, var(--success) 25%, transparent)' },
  '.cm-deletedChunk .cm-deletedText': { background: 'color-mix(in oklab, var(--destructive) 25%, transparent)' },
});
// The form around the editor listens for this. Here it would only add a line.
const LEAVE_RUN_KEY = Prec.highest(keymap.of([{ key: 'Mod-Enter', run: () => true }]));
// Escape closes the list of suggestions first. A side panel would otherwise take the key and close.
const CLOSE_LIST_FIRST = ViewPlugin.define((view) => {
  const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape' && view.hasFocus && completionStatus(view.state)) { e.stopPropagation(); e.preventDefault(); closeCompletion(view); } };
  window.addEventListener('keydown', onKey, true);
  return { destroy: () => window.removeEventListener('keydown', onKey, true) };
});
const SPARQL: Extension = StreamLanguage.define(sparql);
/** A place in the text to underline. */
export interface Mark { start: number; end: number; note?: boolean }
const setMarks = StateEffect.define<Mark[]>();
const MARKS = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(marks, change) {
    for (const e of change.effects) {
      if (!e.is(setMarks)) continue;
      const length = change.state.doc.length;
      return Decoration.set(e.value.map((m) => { const end = Math.min(Math.max(m.end, m.start + 1), length); return Decoration.mark({ class: m.note ? 'cm-note' : 'cm-problem' }).range(Math.max(0, Math.min(m.start, end - 1)), end); }).filter((r) => r.from < r.to), true);
    }
    return marks.map(change.changes);
  },
  provide: (field) => EditorView.decorations.from(field),
});
const SETUP = { foldGutter: false, autocompletion: false, highlightSelectionMatches: false, searchKeymap: false };

interface EditorProps {
  value: string; onValueChange: (value: string) => void; language: 'sql' | 'sparql'; /** What can be completed. */ vocabulary?: Vocabulary; marks?: Mark[]; /** Called with the selected text. */ onSelected?: (text: string) => void;
  minHeight: string; placeholder?: string; attributes: Record<string, string>; onReady?: (view: EditorView) => void;
}

export default function Editor({ value, onValueChange, language, vocabulary, marks, onSelected, minHeight, placeholder, attributes, onReady }: EditorProps) {
  const dark = useTheme().resolved === 'dark';
  const known = JSON.stringify(attributes);
  const extensions = useMemo(() => [
    language === 'sql' ? sql({ dialect: PostgreSQL }) : SPARQL, vocabulary ? autocompletion({ override: [completions(language, vocabulary)], icons: false }) : [], MARKS,
    LEAVE_RUN_KEY, CLOSE_LIST_FIRST, LOOK, EditorView.lineWrapping, EditorView.contentAttributes.of(JSON.parse(known)),
  ], [language, vocabulary, known]);
  const view = useRef<EditorView | null>(null);
  const places = JSON.stringify(marks ?? []);
  useEffect(() => { view.current?.dispatch({ effects: setMarks.of(JSON.parse(places)) }); }, [places, extensions]);
  // Tab moves on to the next field, as everywhere else.
  return <CodeMirror value={value} onChange={onValueChange} extensions={extensions} theme={dark ? DARK : LIGHT} basicSetup={SETUP} indentWithTab={false} minHeight={minHeight} maxHeight="45vh" placeholder={placeholder} onCreateEditor={(v) => { view.current = v; onReady?.(v); }} onUpdate={onSelected && ((u) => { if (u.selectionSet || u.docChanged) { const { from, to } = u.state.selection.main; onSelected(u.state.sliceDoc(from, to)); } })} className="w-full min-w-0 text-base md:text-[0.75rem]" />;
}

/** What changed from one query to another, line by line and word by word. */
export function Changes({ before, after, language }: { before: string; after: string; language: 'sql' | 'sparql' }) {
  const dark = useTheme().resolved === 'dark';
  const extensions = useMemo(() => [
    language === 'sql' ? sql({ dialect: PostgreSQL }) : SPARQL, LOOK, EditorState.readOnly.of(true), EditorView.editable.of(false), EditorView.contentAttributes.of({ 'aria-label': 'Changes', tabindex: '0' }),
    unifiedMergeView({ original: before, mergeControls: false, gutter: true }),
  ], [before, language]);
  return <CodeMirror value={after} extensions={extensions} theme={dark ? DARK : LIGHT} basicSetup={{ ...SETUP, highlightActiveLine: false, highlightActiveLineGutter: false }} maxHeight="60vh" className="overflow-hidden rounded-lg border text-[0.75rem]" />;
}
