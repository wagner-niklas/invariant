// The building blocks every page is made of, composed from shadcn/ui.
import type { AppLink } from '@/lib/iri';
import { cn } from 'cn';
import { ChevronRight, CircleAlert, CircleCheck, Info, Search, TriangleAlert, type LucideIcon } from 'lucide-react';
import type { ComponentProps, ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { Alert, AlertAction, AlertDescription, AlertTitle } from '@/components/ui/alert';
import type { Badge } from '@/components/ui/badge';
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from '@/components/ui/breadcrumb';
import { Button } from '@/components/ui/button';
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from '@/components/ui/empty';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { Item, ItemContent, ItemDescription, ItemGroup, ItemTitle } from '@/components/ui/item';
import { Tip } from '@/components/ui/tip';

export function Page({ wide, className, ...props }: ComponentProps<'div'> & { wide?: boolean }) {
  return <div className={cn('mx-auto flex w-full flex-col gap-5 px-4 py-5 sm:px-6 lg:px-8 lg:py-6', wide ? 'max-w-[1600px]' : 'max-w-6xl', className)} {...props} />;
}

interface HeaderProps { title: ReactNode; description?: ReactNode; back?: { link: AppLink; label: string }; meta?: ReactNode; actions?: ReactNode }

export function PageHeader({ title, description, back, meta, actions }: HeaderProps) {
  return (
    <header className="flex flex-col items-start justify-between gap-x-8 gap-y-4 md:flex-row">
      <div className="flex min-w-0 max-w-3xl flex-col gap-1">
        {back && (
          <Breadcrumb className="mb-1">
            <BreadcrumbList>
              <BreadcrumbItem><BreadcrumbLink asChild><Link {...back.link}>{back.label}</Link></BreadcrumbLink></BreadcrumbItem>
              <BreadcrumbSeparator />
              <BreadcrumbItem className="min-w-0"><BreadcrumbPage className="wrap-anywhere">{title}</BreadcrumbPage></BreadcrumbItem>
            </BreadcrumbList>
          </Breadcrumb>
        )}
        <h1 className="text-2xl font-semibold tracking-tight wrap-anywhere">{title}</h1>
        {description && <p className="text-muted-foreground text-pretty">{description}</p>}
        {meta && <div className="mt-1 flex flex-wrap items-center gap-2 text-muted-foreground">{meta}</div>}
      </div>
      {actions && <div className="flex shrink-0 flex-wrap items-center gap-2 md:pt-0.5">{actions}</div>}
    </header>
  );
}

interface PanelProps extends Omit<ComponentProps<typeof Card>, 'title'> { title?: ReactNode; description?: ReactNode; actions?: ReactNode; flush?: boolean }

/** A Card with its header. `flush` lets a table reach the edges. */
export function Panel({ title, description, actions, flush, className, children, ...props }: PanelProps) {
  const head = !!(title || actions);
  return (
    <Card size="sm" className={cn('min-w-0', flush && (head ? 'gap-2 pb-0' : 'py-0'), className)} {...props}>
      {head && (
        <CardHeader className="max-sm:flex max-sm:flex-col">
          <CardTitle role="heading" aria-level={2} className="min-w-0 wrap-anywhere">{title}</CardTitle>
          {description && <CardDescription>{description}</CardDescription>}
          {actions && <CardAction className="flex flex-wrap items-center gap-2 max-sm:self-start">{actions}</CardAction>}
        </CardHeader>
      )}
      {children && <CardContent className={cn('flex min-w-0 flex-col', flush ? 'px-0' : 'gap-4')}>{children}</CardContent>}
    </Card>
  );
}

/** Filters above a list. */
export function Toolbar({ className, ...props }: ComponentProps<'div'>) {
  return <div className={cn('flex flex-wrap items-center gap-2', className)} {...props} />;
}

export function SearchInput({ value, onValueChange, label, className, ...props }: { value: string; onValueChange: (value: string) => void; label: string } & Omit<ComponentProps<'input'>, 'value' | 'onChange'>) {
  return (
    <InputGroup className={cn('w-full sm:w-72', className)}>
      <InputGroupAddon><Search /></InputGroupAddon>
      <Tip text={label}><InputGroupInput type="search" placeholder={label} aria-label={label} value={value} onChange={(e) => onValueChange(e.target.value)} {...props} /></Tip>
    </InputGroup>
  );
}

export function EmptyState({ icon: Icon, title, children, action }: { icon?: LucideIcon; title: string; children?: ReactNode; action?: ReactNode }) {
  return (
    <Empty>
      <EmptyHeader>
        {Icon && <EmptyMedia variant="icon"><Icon /></EmptyMedia>}
        <EmptyTitle>{title}</EmptyTitle>
        {children && <EmptyDescription>{children}</EmptyDescription>}
      </EmptyHeader>
      {action && <EmptyContent>{action}</EmptyContent>}
    </Empty>
  );
}

export type Tone = NonNullable<ComponentProps<typeof Badge>['variant']>;

const NOTICE = { info: [Info, 'info'], success: [CircleCheck, 'success'], warning: [TriangleAlert, 'warning'], error: [CircleAlert, 'destructive'] } as const;

/** An Alert with the icon of its tone. Only errors interrupt a screen reader. */
export function Notice({ tone = 'info', title, children, className, action }: { tone?: keyof typeof NOTICE; title?: ReactNode; children?: ReactNode; className?: string; action?: ReactNode }) {
  const [Icon, variant] = NOTICE[tone];
  return (
    <Alert variant={variant} role={tone === 'error' ? 'alert' : undefined} className={cn(!!action && 'pr-28!', className)}>
      <Icon aria-hidden />
      {title && <AlertTitle>{title}</AlertTitle>}
      {children && <AlertDescription className="min-w-0 wrap-anywhere">{children}</AlertDescription>}
      {action && <AlertAction>{action}</AlertAction>}
    </Alert>
  );
}

/** Names with their values, side by side. */
export function Facts({ items, className }: { items: [name: ReactNode, value: ReactNode][]; className?: string }) {
  return (
    <ItemGroup className={cn('grid grid-cols-2 gap-x-8 gap-y-3! lg:grid-cols-3', className)}>
      {items.map(([name, value], i) => (
        <Item key={i} role="listitem" size="xs" className="items-start p-0">
          <ItemContent className="min-w-0"><ItemDescription className="text-xs">{name}</ItemDescription><ItemTitle className="line-clamp-none block font-normal wrap-anywhere">{value}</ItemTitle></ItemContent>
        </Item>
      ))}
    </ItemGroup>
  );
}

/** Something secondary that opens in place. */
export function Details({ label, children, className, defaultOpen }: { label: ReactNode; children: ReactNode; className?: string; defaultOpen?: boolean }) {
  return (
    <Collapsible className={className} defaultOpen={defaultOpen}>
      <CollapsibleTrigger asChild><Button title="Show or hide this part" type="button" variant="ghost" size="sm" className="group text-muted-foreground -ml-2"><ChevronRight className="transition-transform group-data-[state=open]:rotate-90" />{label}</Button></CollapsibleTrigger>
      <CollapsibleContent className="pt-2">{children}</CollapsibleContent>
    </Collapsible>
  );
}

/** Added and removed statement counts. */
export function Delta({ added, removed }: { added: number; removed: number }) {
  return <span className="whitespace-nowrap tabular-nums"><span className="text-success">+{added.toLocaleString('en-GB')}</span> <span className="text-destructive">−{removed.toLocaleString('en-GB')}</span></span>;
}
