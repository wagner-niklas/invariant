import { cn } from 'cn';
import { cloneElement, useId, type FormEvent, type ReactElement, type ReactNode } from 'react';
import { Checkbox } from '@/components/ui/checkbox';
import { Field, FieldDescription, FieldError, FieldLabel } from '@/components/ui/field';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from '@/components/ui/sheet';
import { Tip } from '@/components/ui/tip';

/** A label tied to its control, with an optional hint, or what is wrong in its place. */
export function FormField({ label, hint, problem, children, className }: { label: string; hint?: ReactNode; problem?: string; children: ReactElement<{ id?: string; 'aria-describedby'?: string; 'aria-invalid'?: boolean }>; className?: string }) {
  const id = useId();
  return (
    <Field className={cn('min-w-0', className)} data-invalid={!!problem || undefined}>
      <FieldLabel id={`${id}-label`} htmlFor={id}>{label}</FieldLabel>
      {cloneElement(children, { id, ...(hint || problem ? { 'aria-describedby': `${id}-hint` } : {}), ...(problem ? { 'aria-invalid': true } : {}) })}
      {problem ? <FieldError id={`${id}-hint`}>{problem}</FieldError> : hint && <FieldDescription id={`${id}-hint`}>{hint}</FieldDescription>}
    </Field>
  );
}

export interface Option { value: string; label: string; disabled?: boolean }
const NONE = '\u0000none'; // Radix has no empty value; the app uses '' for "all" and "none".

export function Choice({ id, value, onValueChange, options, label, title, placeholder, className, disabled, size }: {
  id?: string; value: string; onValueChange: (value: string) => void; options: Option[]; label?: string; /** Shown on hover; the label if there is nothing to add. */ title?: string; placeholder?: string; className?: string; disabled?: boolean; size?: 'sm' | 'default';
}) {
  return (
    <Select value={value || (options.some((o) => !o.value) ? NONE : '')} onValueChange={(v) => onValueChange(v === NONE ? '' : v)} disabled={disabled}>
      <SelectTrigger id={id} size={size} title={title ?? label} aria-label={id ? undefined : label} className={cn('max-w-full min-w-0 [&>span]:truncate', className)}><SelectValue placeholder={placeholder ?? 'Select an option'} /></SelectTrigger>
      <SelectContent position="popper">
        {options.map((o) => <SelectItem key={o.value} value={o.value || NONE} disabled={o.disabled}>{o.label}</SelectItem>)}
      </SelectContent>
    </Select>
  );
}

export function CheckLabel({ checked, onCheckedChange, children, title, disabled, className, labelClassName }: { checked: boolean | 'indeterminate'; onCheckedChange: (checked: boolean) => void; children: ReactNode; title?: string; disabled?: boolean; className?: string; labelClassName?: string }) {
  const id = useId();
  return (
    <Tip text={title}><Field orientation="horizontal" data-disabled={disabled} className={cn('w-auto gap-2', className)}>
      <Checkbox id={id} checked={checked} disabled={disabled} onCheckedChange={(v) => onCheckedChange(v === true)} />
      <FieldLabel htmlFor={id} className={cn('font-normal', labelClassName)}>{children}</FieldLabel>
    </Field></Tip>
  );
}

/** A panel from the right, for looking at one thing or editing it without leaving the page. */
export function SidePanel({ open, onOpenChange, title, description, children, className }: {
  open: boolean; onOpenChange: (open: boolean) => void; title: ReactNode; description?: ReactNode; children: ReactNode; className?: string;
}) {
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent onEscapeKeyDown={(e) => { if (document.querySelector('[data-slot=combobox-content][data-open]')) e.preventDefault(); }} className={cn('gap-0 data-[side=right]:w-full data-[side=right]:sm:max-w-xl', className)} {...(description ? {} : { 'aria-describedby': undefined })}>
        <SheetHeader className="border-b pr-12">
          <SheetTitle className="wrap-anywhere">{title}</SheetTitle>
          {description && <SheetDescription>{description}</SheetDescription>}
        </SheetHeader>
        <div className="flex-1 overflow-y-auto p-6">{children}</div>
      </SheetContent>
    </Sheet>
  );
}

/** Submits without a page load. */
export const onSubmit = (handler: () => void) => (event: FormEvent) => { event.preventDefault(); event.stopPropagation(); handler(); };
