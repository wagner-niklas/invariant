// Markdown by react-markdown, drawn with the app's own parts. It builds elements, never HTML
// strings, so text from a page or a model cannot inject markup.
import type { ComponentProps } from 'react';
import ReactMarkdown, { type Components } from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { Code, CodeView } from '@/components/code';
import { SmartLink } from '@/components/links';
import { Checkbox } from '@/components/ui/checkbox';
import { Separator } from '@/components/ui/separator';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';

const heading = (Tag: 'h2' | 'h3' | 'h4') => ({ children }: ComponentProps<'h2'>) => <Tag className="mt-2 font-semibold first:mt-0">{children}</Tag>;

const PARTS: Components = {
  // The page has the first heading.
  h1: heading('h2'), h2: heading('h3'), h3: heading('h4'), h4: heading('h4'), h5: heading('h4'), h6: heading('h4'),
  p: ({ children }) => <p>{children}</p>,
  // Links lead to web pages or into the app; anything else stays text.
  a: ({ href = '', children }) => (/^(https?:\/\/|\/(?!\/))/.test(href) ? <SmartLink href={href} className="text-primary">{children}</SmartLink> : <>{children}</>),
  // A picture from elsewhere would tell its server who is reading.
  img: ({ alt }) => <>{alt}</>,
  ul: ({ children }) => <ul className="ml-5 flex list-disc flex-col gap-1">{children}</ul>,
  ol: ({ children, start }) => <ol start={start} className="ml-5 flex list-decimal flex-col gap-1">{children}</ol>,
  li: ({ children }) => <li>{children}</li>,
  input: ({ checked }) => <Checkbox checked={!!checked} disabled className="mr-1.5 inline-flex align-text-bottom" />,
  blockquote: ({ children }) => <blockquote className="border-l-2 pl-6 italic">{children}</blockquote>,
  hr: () => <Separator />,
  pre: ({ children }) => <>{children}</>,
  code: ({ className, children }) => {
    const text = String(children ?? ''), language = /language-(\S+)/.exec(className ?? '')?.[1];
    return language || text.includes('\n') ? <CodeView code={text.replace(/\n$/, '')} language={language} /> : <Code>{children}</Code>;
  },
  table: ({ children }) => <Table>{children}</Table>, thead: ({ children }) => <TableHeader>{children}</TableHeader>, tbody: ({ children }) => <TableBody>{children}</TableBody>,
  tr: ({ children }) => <TableRow>{children}</TableRow>, th: ({ children }) => <TableHead>{children}</TableHead>, td: ({ children }) => <TableCell>{children}</TableCell>,
};

export function Markdown({ children }: { children: string }) {
  return <div className="flex max-w-prose flex-col gap-3 leading-relaxed"><ReactMarkdown remarkPlugins={[remarkGfm]} components={PARTS}>{children}</ReactMarkdown></div>;
}
