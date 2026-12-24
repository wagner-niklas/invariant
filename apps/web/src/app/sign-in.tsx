// The pages before the app: signing in, signing up, and choosing a password with a link.
import { useEffect, useState, type ReactNode } from 'react';
import { Logo } from '@/brand/logo';
import { SubmitButton } from '@/components/action';
import { FormField, onSubmit } from '@/components/form';
import { LoadingMark } from '@/components/loading';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { FieldError, FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { get, post } from '@/lib/api';
import { errorText } from '@/lib/format';

function Entrance({ title, description, children }: { title: string; description?: ReactNode; children: ReactNode }) {
  return (
    <main className="grid min-h-full place-items-center p-6">
      <Card className="w-full max-w-sm">
        <CardHeader>
          <Logo aria-hidden className="mb-4 h-7 w-auto justify-self-start" />
          <CardTitle role="heading" aria-level={1} className="text-xl">{title}</CardTitle>
          {description && <CardDescription>{description}</CardDescription>}
        </CardHeader>
        <CardContent>{children}</CardContent>
      </Card>
    </main>
  );
}

interface Ways { accounts: boolean; shared: boolean; oidc?: string | null; sign_up: boolean; shortest: number }

export function SignIn({ message, onDone }: { message: string; onDone: () => Promise<void> }) {
  const [ways, setWays] = useState<Ways | null>(null);
  const [joining, setJoining] = useState(false);
  const [asked, setAsked] = useState(false);
  const [email, setEmail] = useState('');
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [pending, setPending] = useState(false);
  // A server that does not answer yet: the form is there, and says so when it is sent.
  useEffect(() => { get<Ways>('/api/auth').then(setWays, () => setWays({ accounts: true, shared: true, sign_up: false, shortest: 8 })); }, []);
  if (!ways) return <LoadingMark label="Opening Invariant" className="h-svh" />;
  const to = (join: boolean) => { setJoining(join); setAsked(false); setPassword(''); setError(''); };
  const submit = async () => {
    setPending(true);
    setError('');
    try {
      if (joining) {
        await post('/api/auth/sign-up', { email, name, password });
        setPassword('');
        setAsked(true);
      } else {
        await post('/api/auth/sign-in', { email, password });
        await onDone();
      }
    } catch (e) { setError(errorText(e)); }
    setPending(false);
  };
  if (asked) return (
    <Entrance title="Almost there" description="If this address is new here, an administrator now sees your request. Sign in once they have let you in.">
      <Button title="To the sign-in page" variant="outline" onClick={() => to(false)}>Back to sign in</Button>
    </Entrance>
  );
  const description = joining ? 'An administrator lets you in before you can sign in.'
    : ways.accounts ? undefined
    : 'Nobody has an account yet. Open the setup link that the server printed in its log.';
  return (
    <Entrance title={joining ? 'Ask for an account' : 'Sign in to Invariant'} description={description}>
      <form onSubmit={onSubmit(submit)}>
        <FieldGroup>
          {ways.accounts && <>
            <FormField label="Email"><Input type="email" autoComplete="username" autoFocus required value={email} onChange={(e) => setEmail(e.target.value)} /></FormField>
            {joining && <FormField label="Name"><Input autoComplete="name" required maxLength={80} value={name} onChange={(e) => setName(e.target.value)} /></FormField>}
            <FormField label="Password" hint={joining ? `At least ${ways.shortest} characters.` : undefined}><Input type="password" autoComplete={joining ? 'new-password' : 'current-password'} required minLength={joining ? ways.shortest : undefined} value={password} onChange={(e) => setPassword(e.target.value)} /></FormField>
          </>}
          {error ? <FieldError>{error}</FieldError> : message && <p role="status" className="text-muted-foreground text-sm">{message}</p>}
          {ways.accounts && <SubmitButton title={joining ? 'Sends the request to the administrators' : 'Signs in with your account'} pending={pending}>{joining ? 'Ask for an account' : 'Sign in'}</SubmitButton>}
          {ways.oidc && <Button asChild variant="outline" title="Signs in through your organisation"><a href="/api/auth/oidc">Sign in with {ways.oidc}</a></Button>}
          {ways.sign_up && <Button type="button" variant="link" size="sm" title={joining ? 'For people with an account' : 'For people without an account'} onClick={() => to(!joining)}>{joining ? 'I have an account' : 'Ask for an account'}</Button>}
          {ways.accounts && !joining && <p className="text-muted-foreground text-xs">Forgot your password? Ask an administrator for a new link.</p>}
        </FieldGroup>
      </form>
    </Entrance>
  );
}

/** For the first administrator, people who were invited, and forgotten passwords. */
export function ChoosePassword({ link, onDone, onCancel }: { link: string; onDone: () => Promise<void>; onCancel: () => void }) {
  const [account, setAccount] = useState<{ email: string; name: string; shortest: number } | null>(null);
  const [email, setEmail] = useState('');
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [pending, setPending] = useState(false);
  useEffect(() => {
    setAccount(null);
    setError('');
    post<{ email: string; name: string; shortest: number }>('/api/auth/link', { link }).then((a) => { setAccount(a); setEmail(a.email); setName(a.name); }, (e) => setError(errorText(e)));
  }, [link]);
  if (!account) {
    if (!error) return <LoadingMark label="Opening Invariant" className="h-svh" />;
    return <Entrance title="This link does not work" description={error}><Button title="To the sign-in page" variant="outline" onClick={onCancel}>Continue to Invariant</Button></Entrance>;
  }
  const submit = async () => {
    setPending(true);
    setError('');
    try {
      await post('/api/auth/password', { link, email, name, password });
      await onDone();
    } catch (e) { setError(errorText(e)); setPending(false); }
  };
  return (
    <Entrance title={account.name ? 'Choose a new password' : 'Create your account'}>
      <form onSubmit={onSubmit(submit)}>
        <FieldGroup>
          <FormField label="Email"><Input type="email" autoComplete="username" required readOnly={!!account.email} autoFocus={!account.email} value={email} onChange={(e) => setEmail(e.target.value)} /></FormField>
          <FormField label="Name"><Input autoComplete="name" required maxLength={80} autoFocus={!!account.email && !account.name} value={name} onChange={(e) => setName(e.target.value)} /></FormField>
          <FormField label="Password" hint={`At least ${account.shortest} characters.`}><Input type="password" autoComplete="new-password" required minLength={account.shortest} value={password} onChange={(e) => setPassword(e.target.value)} /></FormField>
          {error && <FieldError>{error}</FieldError>}
          <SubmitButton title="Saves the password and signs in" pending={pending}>Save and sign in</SubmitButton>
        </FieldGroup>
      </form>
    </Entrance>
  );
}
