// Search-based link picker on shadcn's Combobox: chips for several items, a field for one.
import { useId, useState } from 'react';
import { Combobox, ComboboxChip, ComboboxChips, ComboboxChipsInput, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem, ComboboxList, ComboboxValue, useComboboxAnchor } from '@/components/ui/combobox';
import { Field, FieldLabel } from '@/components/ui/field';
import { ItemContent, ItemDescription, ItemTitle } from '@/components/ui/item';
import { Tip } from '@/components/ui/tip';

export interface PickerOption { id: string; label: string; hint?: string }

export function Picker({ label, options, value, onValueChange, single, allowUrl, placeholder = 'Search to add', hideLabel, onSearch, searching }: {
  label: string; options: PickerOption[]; value: string[]; onValueChange: (value: string[]) => void; single?: boolean; allowUrl?: boolean; placeholder?: string; hideLabel?: boolean;
  /** Told what is typed, to bring options that are not loaded yet. */
  onSearch?: (text: string) => void; /** Those options are on their way. */ searching?: boolean;
}) {
  const id = useId();
  const anchor = useComboboxAnchor();
  const [term, setTerm] = useState('');
  // Inside a side panel the list has to be part of the panel, which traps focus and clicks.
  const [container, setContainer] = useState<HTMLElement | null>(null);
  const known = new Map(options.map((o) => [o.id, o]));
  const name = (item: string) => known.get(item)?.label ?? item;
  const link = allowUrl && /^https?:\/\/\S+$/.test(term.trim()) ? term.trim() : null;
  const shared = {
    items: link ? [link, ...known.keys()] : [...known.keys()], limit: 50, itemToStringLabel: name, onInputValueChange: (text: string) => { setTerm(text); onSearch?.(text); },
    filter: (item: string, text: string) => item === link || `${name(item)} ${known.get(item)?.hint ?? ''}`.toLowerCase().includes(text.trim().toLowerCase()),
  };
  const list = (
    <ComboboxContent anchor={single ? undefined : anchor} container={container ?? undefined}>
      <ComboboxEmpty>{searching ? <span role="status" className="shimmer">Searching…</span> : options.length || onSearch ? 'No match.' : 'Nothing to choose from yet.'}</ComboboxEmpty>
      <ComboboxList>
        {(item: string) => (
          <ComboboxItem key={item} value={item}>
            <ItemContent className="min-w-0 gap-0"><ItemTitle className="line-clamp-none font-normal wrap-anywhere">{item === link ? `Add link ${link}` : name(item)}</ItemTitle>{known.get(item)?.hint && <ItemDescription className="text-xs wrap-anywhere">{known.get(item)!.hint}</ItemDescription>}</ItemContent>
          </ComboboxItem>
        )}
      </ComboboxList>
    </ComboboxContent>
  );
  return (
    <Field ref={(node: HTMLDivElement | null) => setContainer(node?.closest<HTMLElement>('[data-slot=sheet-content]') ?? null)}>
      <FieldLabel htmlFor={id} className={hideLabel ? 'sr-only' : undefined}>{label}</FieldLabel>
      {single ? (
        <Combobox {...shared} value={value[0] ?? null} onValueChange={(v: string | null) => onValueChange(v ? [v] : [])}>
          <Tip text={value[0] ? name(value[0]) : placeholder}><ComboboxInput id={id} placeholder={placeholder} showClear={value.length > 0} className="w-full" /></Tip>
          {list}
        </Combobox>
      ) : (
        <Combobox multiple {...shared} value={value} onValueChange={(v: string[]) => onValueChange(v)}>
          <ComboboxChips ref={anchor}>
            <ComboboxValue>{(chosen: string[]) => <>
              {chosen.map((item) => <ComboboxChip key={item} className="max-w-full" aria-label={name(item)}><Tip text={name(item)}><span className="truncate">{name(item)}</span></Tip></ComboboxChip>)}
              <Tip text={placeholder}><ComboboxChipsInput id={id} placeholder={chosen.length ? '' : placeholder} /></Tip>
            </>}</ComboboxValue>
          </ComboboxChips>
          {list}
        </Combobox>
      )}
    </Field>
  );
}
