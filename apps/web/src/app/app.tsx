import { QueryClientProvider } from '@tanstack/react-query';
import { Suspense, useCallback, useEffect, useState } from 'react';
import { Router } from '@/app/router';
import { SessionProvider } from '@/app/session';
import { Logo } from '@/brand/logo';
import { ChoosePassword, SignIn } from '@/app/sign-in';
import { LoadingMark } from '@/components/loading';
import { Toaster } from '@/components/ui/sonner';
import { TooltipProvider } from '@/components/ui/tooltip';
import { ApiError, get, post, queryClient } from '@/lib/api';
import { errorText } from '@/lib/format';
import { forget } from '@/lib/query-store';
import type { Me } from '@/lib/types';

/** A link carries its secret in the fragment, which never reaches the server's logs. */
function takeFromHash(name: 'link' | 'signin') {
  const value = location.hash.match(new RegExp(`[#&]${name}=([^&]+)`))?.[1];
  if (!value) return null;
  history.replaceState(history.state, '', location.pathname + location.search);
  return decodeURIComponent(value);
}

/** The logo draws itself, once per browser session. */
function Splash() {
  const [phase, setPhase] = useState<'on' | 'fading' | 'off'>(() => (sessionStorage.getItem('inv.revealed') || matchMedia('(prefers-reduced-motion: reduce)').matches ? 'off' : 'on'));
  useEffect(() => {
    if (phase !== 'on') return;
    sessionStorage.setItem('inv.revealed', '1');
    const fade = setTimeout(() => setPhase('fading'), 1700);
    const end = setTimeout(() => setPhase('off'), 2200);
    return () => { clearTimeout(fade); clearTimeout(end); };
    // Runs once, on opening.
  }, []);
  if (phase === 'off') return null;
  return <div aria-hidden className={`bg-background fixed inset-0 z-50 grid place-items-center transition-opacity duration-500 ${phase === 'fading' ? 'pointer-events-none opacity-0' : ''}`}><Logo className="logo-reveal h-auto w-[min(24rem,75vw)]" /></div>;
}

/** Why the identity provider's sign-in ended without one. */
const REFUSED: Record<string, string> = {
  unknown: 'Nobody has invited this address yet. Ask an administrator for an account.',
  unchecked: 'The identity provider does not say that this email address is yours.',
  waiting: 'Your account waits for an administrator to let you in.',
  failed: 'Signing in did not work. Try again.',
};

export function App() {
  const [me, setMe] = useState<Me | null>(null);
  const [state, setState] = useState<'loading' | 'out' | 'in'>('loading');
  const [message, setMessage] = useState('');
  const [link, setLink] = useState<string | null>(null);
  const leave = useCallback((text: string) => { queryClient.clear(); forget(); setMe(null); setMessage(text); setState('out'); }, []);
  const signOut = useCallback(() => {
    // Without an answer the session ends by itself.
    void post('/api/auth/sign-out').catch(() => {});
    forget({ texts: true });
    leave('Signed out.');
  }, [leave]);
  const signIn = useCallback(async () => {
    try {
      const next = await get<Me>('/api/me');
      queryClient.clear();
      setMe(next);
      setMessage('');
      setState('in');
    } catch (error) {
      // Nobody is signed in here; what the sign-in page was told stays on it.
      if (!(error instanceof ApiError && error.status === 401)) setMessage(`The server did not answer: ${errorText(error)}. Reload the page to try again.`);
      setState('out');
    }
  }, []);

  useEffect(() => {
    const take = () => {
      // Taken once: React runs this twice in development, and the address is empty the second time.
      const found = takeFromHash('link');
      if (found) setLink(found);
      const refused = takeFromHash('signin');
      if (refused) setMessage(REFUSED[refused] ?? 'Signing in did not work. Try again.');
    };
    take();
    void signIn();
    const onHash = () => { if (/[#&]link=/.test(location.hash)) take(); };
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, [signIn]);
  useEffect(() => {
    if (state !== 'in') return;
    const expired = () => leave('You have been signed out.');
    window.addEventListener('inv:unauthorized', expired);
    return () => window.removeEventListener('inv:unauthorized', expired);
  }, [state, leave]);

  return (
    <QueryClientProvider client={queryClient}>
      <TooltipProvider delayDuration={300}>
        {link && <ChoosePassword link={link} onDone={async () => { await signIn(); setLink(null); }} onCancel={() => setLink(null)} />}
        {!link && state === 'out' && <SignIn message={message} onDone={signIn} />}
        {!link && state === 'loading' && <LoadingMark label="Opening Invariant" className="h-svh" />}
        {!link && state === 'in' && me && <Suspense fallback={<LoadingMark label="Opening Invariant" className="h-svh" />}><SessionProvider me={me} onSignOut={signOut}><Router /></SessionProvider></Suspense>}
        <Toaster position="top-center" />
        <Splash />
      </TooltipProvider>
    </QueryClientProvider>
  );
}
