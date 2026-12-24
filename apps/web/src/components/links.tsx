import { cn } from 'cn';
import type { ComponentProps, ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { useMore } from '@/components/more';
import { Panel } from '@/components/page';
import { Item, ItemContent, ItemDescription, ItemGroup, ItemTitle } from '@/components/ui/item';
import { useSession } from '@/app/session';
import { isWeb, linkFor, linkFromText, resourceLink, shortIri, type AppLink } from '@/lib/iri';
import type { Ref } from '@/lib/types';

/** A link inside the app, or to another site in a new tab. `href` is for an address that arrives as
 * text, from the server or from what somebody wrote. */
export function SmartLink({ href, link, className, ...props }: ({ href: string; link?: never } | { link: AppLink; href?: never }) & Omit<ComponentProps<'a'>, 'href'>) {
  const style = cn('link wrap-anywhere', className);
  return <Link {...props} {...(link ?? linkFromText(href!))} className={style} />;
}

/** The page of an IRI, named. */
export function IriLink({ iri, children, className }: { iri: string; children?: ReactNode; className?: string }) {
  const { base } = useSession();
  return <SmartLink link={linkFor(iri, base)} className={className}>{children ?? shortIri(iri, base)}</SmartLink>;
}

/** The statements about an IRI of ours; other IRIs lead to their own site. */
export function RawIri({ iri, className }: { iri: string; className?: string }) {
  const { base } = useSession();
  return <SmartLink link={iri.startsWith(base) || !isWeb(iri) ? resourceLink(iri) : linkFromText(iri)} className={className}>{shortIri(iri, base)}</SmartLink>;
}

export function LinkPanel({ title, items, footer, empty }: { title: string; items: (Ref & { note?: ReactNode; link?: AppLink })[]; footer?: ReactNode; empty?: string }) {
  const { base } = useSession();
  const { shown, more } = useMore(items, 20);
  if (!items.length && !footer && !empty) return null;
  return (
    <Panel title={title}>
      {items.length > 0 ? (
        <ItemGroup className="-mx-2.5 -my-1.5 w-auto gap-0!">
          {shown.map((x) => (
            <div role="listitem" key={x.iri}><Item asChild size="xs"><SmartLink link={x.link ?? linkFor(x.iri, base)} className="hover:no-underline">
              <ItemContent className="min-w-0"><ItemTitle className="line-clamp-none wrap-anywhere">{x.label}</ItemTitle>{x.note && <ItemDescription className="text-xs">{x.note}</ItemDescription>}</ItemContent>
            </SmartLink></Item></div>
          ))}
        </ItemGroup>
      ) : <p className="text-muted-foreground">{empty ?? 'None yet.'}</p>}
      {more}
      {footer}
    </Panel>
  );
}
