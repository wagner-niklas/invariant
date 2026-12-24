import { cn } from 'cn';
import { ChevronLeft, ChevronRight, ChevronsUpDown, GitCommitHorizontal, LogOut, Monitor, Moon, Sun } from 'lucide-react';
import { useEffect, useState } from 'react';
import { Link, Outlet, useCanGoBack, useRouter, useRouterState, type ErrorComponentProps } from '@tanstack/react-router';
import { Logo, Mark } from '@/brand/logo';
import { CommandMenu } from '@/app/command-menu';
import { MENU, MENU_END, REVIEW, TITLES, type NavItem, type Section } from '@/app/nav';
import { useSession } from '@/app/session';
import { ConfirmHost } from '@/components/confirm';
import { CreateProvider, NewMenu } from '@/components/create/create';
import { Notice, Page } from '@/components/page';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSeparator, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { Sidebar, SidebarContent, SidebarFooter, SidebarGroup, SidebarGroupContent, SidebarHeader, SidebarInset, SidebarMenu, SidebarMenuBadge, SidebarMenuButton, SidebarMenuItem, SidebarProvider, SidebarRail, SidebarTrigger, useSidebar } from '@/components/ui/sidebar';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { Badge } from '@/components/ui/badge';
import { queryClient } from '@/lib/api';
import { count, errorText } from '@/lib/format';
import { useTheme, type ThemePreference } from '@/lib/theme';
import { Tip } from '@/components/ui/tip';

/** The page someone chose last, whether or not it is there yet. */
const useChosenPath = () => useRouterState({ select: (s) => s.location.pathname });

function Entries({ items, className }: { items: (NavItem | Section)[]; className?: string }) {
  const { pending, found } = useSession().status.review;
  const pathname = useChosenPath();
  const { setOpenMobile } = useSidebar();
  return (
    <SidebarGroup className={className}>
      <SidebarGroupContent>
        <SidebarMenu className="gap-0.5">
          {items.map((x) => {
            const { title, about, icon: Icon } = x;
            const path = 'tabs' in x ? x.tabs[0]!.path : x.path;
            const active = 'tabs' in x ? (x.inside as string[]).includes(pathname) || x.tabs.some((t) => t.path === pathname) : pathname === path;
            return (
              <SidebarMenuItem key={path}>
                <SidebarMenuButton asChild isActive={active} tooltip={`${title}: ${about}`}>
                  <Link to={path} aria-current={active ? 'page' : undefined} onClick={() => setOpenMobile(false)}><Icon /><span>{title}</span></Link>
                </SidebarMenuButton>
                {x === REVIEW && pending > found && <SidebarMenuBadge aria-label={`${pending - found} waiting`}>{pending - found}</SidebarMenuBadge>}
              </SidebarMenuItem>
            );
          })}
        </SidebarMenu>
      </SidebarGroupContent>
    </SidebarGroup>
  );
}

const MainNav = () => <><Entries items={MENU} /><Entries items={MENU_END} className="mt-auto" /></>;

function Account() {
  const { me, signOut } = useSession();
  const { preference, setTheme } = useTheme();
  return (
    <SidebarMenu>
      <SidebarMenuItem>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <SidebarMenuButton tooltip="Your account, the theme and signing out" size="lg" aria-label={`Account: ${me.name}`}>
              <Avatar aria-hidden><AvatarFallback className="bg-primary/15 text-primary font-semibold">{(me.name || '?').trim().charAt(0).toUpperCase()}</AvatarFallback></Avatar>
              <span className="grid min-w-0 flex-1 leading-tight"><span className="truncate font-medium">{me.name}</span><span className="text-muted-foreground truncate text-xs">{me.scopes.join(', ')}</span></span>
              <ChevronsUpDown className="ml-auto opacity-60" />
            </SidebarMenuButton>
          </DropdownMenuTrigger>
          <DropdownMenuContent side="top" align="start" className="w-(--radix-dropdown-menu-trigger-width) min-w-52">
            <DropdownMenuLabel className="text-muted-foreground text-xs">Theme</DropdownMenuLabel>
            <DropdownMenuRadioGroup value={preference} onValueChange={(v) => setTheme(v as ThemePreference)}>
              <DropdownMenuRadioItem title="Light or dark, as this device is set" value="system"><Monitor />System</DropdownMenuRadioItem>
              <DropdownMenuRadioItem title="Always light" value="light"><Sun />Light</DropdownMenuRadioItem>
              <DropdownMenuRadioItem title="Always dark" value="dark"><Moon />Dark</DropdownMenuRadioItem>
            </DropdownMenuRadioGroup>
            <DropdownMenuSeparator />
            <DropdownMenuItem title="Ends the sign-in and forgets your queries in this browser" onSelect={signOut}><LogOut />Sign out</DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </SidebarMenuItem>
    </SidebarMenu>
  );
}

/** Steps through the browser's own history, so it always agrees with the browser's buttons. */
function HistoryButtons() {
  useRouterState({ select: (s) => s.location.href }); // Renders again after each step, when what is possible may have changed.
  const { history } = useRouter();
  const canGoBack = useCanGoBack();
  // Browsers without the Navigation API cannot tell about the way forward, so there it stays available.
  const nav = (window as { navigation?: { canGoForward: boolean } }).navigation;
  return (
    <div className="flex shrink-0 items-center">
      <Button size="icon-sm" variant="ghost" aria-label="Back" title="Back to the page before" disabled={!canGoBack} onClick={() => history.back()}><ChevronLeft /></Button>
      <Button size="icon-sm" variant="ghost" aria-label="Forward" title="Forward to the page you came back from" disabled={nav && !nav.canGoForward} onClick={() => history.forward()}><ChevronRight /></Button>
    </div>
  );
}

export function RouteError({ error }: ErrorComponentProps) {
  return (
    <Page>
      <Notice tone="error" title="This page could not load" action={<Button title="Loads the page again" size="sm" variant="outline" onClick={() => { queryClient.clear(); location.reload(); }}>Try again</Button>}>{errorText(error)}</Notice>
    </Page>
  );
}

/** The logo, leading home. It plays when clicked. */
function Brand() {
  const [clicks, setClicks] = useState(0);
  const [playing, setPlaying] = useState(false);
  useEffect(() => {
    if (!clicks) return;
    const end = setTimeout(() => setPlaying(false), 1700);
    return () => clearTimeout(end);
  }, [clicks]);
  const move = playing ? 'logo-playing' : undefined;
  // A new key draws the logo anew, so another click starts over.
  return (
    <Link to="/" onClick={() => { setClicks(clicks + 1); setPlaying(true); }} className={cn('flex h-8 items-center px-1.5 transition-opacity', !playing && 'hover:opacity-75')} aria-label="Invariant, overview">
      <Logo key={`logo${clicks}`} aria-hidden className={cn('h-4 w-auto shrink-0 group-data-[collapsible=icon]:hidden', move)} />
      <Mark key={`mark${clicks}`} className={cn('hidden w-5 shrink-0 group-data-[collapsible=icon]:block', move)} />
    </Link>
  );
}

export function Shell() {
  const { status } = useSession();
  const chosen = useChosenPath();
  useEffect(() => { document.title = chosen === '/' ? 'Invariant' : `${TITLES[chosen] ?? 'Invariant'} · Invariant`; }, [chosen]);
  const { approved } = status.review;
  return (
    <CreateProvider><SidebarProvider defaultOpen={!document.cookie.includes('sidebar_state=false')}>
      <a href="#main" className="bg-popover sr-only z-50 rounded-md px-3 py-2 focus:not-sr-only focus:fixed focus:top-2 focus:left-2">Skip to content</a>
      <Sidebar collapsible="icon" className="z-30">
        <SidebarHeader>
          <Brand />
        </SidebarHeader>
        <SidebarContent className="gap-0"><nav aria-label="Main" className="flex flex-1 flex-col"><MainNav /></nav></SidebarContent>
        <SidebarFooter><Account /></SidebarFooter>
        <SidebarRail />
      </Sidebar>
      <SidebarInset id="main" tabIndex={-1} className="min-w-0 outline-none">
        <div className="bg-background/90 sticky top-0 z-20 flex h-12 shrink-0 items-center gap-2 border-b px-3 backdrop-blur">
          <SidebarTrigger />
          <HistoryButtons />
          <CommandMenu />
          <div className="ml-auto flex items-center gap-2">
            {approved > 0 && <Button title="Approved changes that are not live yet. Opens Review to publish them." asChild size="sm" variant="outline"><Link to="/review" search={{ status: 'approved' }}><GitCommitHorizontal className="text-primary" /><span className="hidden sm:inline">{count(approved, 'change')} to publish</span><span className="sm:hidden">{approved}</span></Link></Button>}
            <NewMenu size="sm" variant="outline" compact />
            <Badge asChild variant="outline" className="hidden tabular-nums sm:inline-flex"><Tip text="The published revision. Opens all revisions."><Link to="/revisions">r{status.revision}</Link></Tip></Badge>
          </div>
        </div>
        <Outlet />
      </SidebarInset>
      <ConfirmHost />
    </SidebarProvider></CreateProvider>
  );
}
