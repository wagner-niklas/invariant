// Stands alone, so that it is made once: when a file with forms is reloaded while developing, the
// provider and the pages must still mean the same context.
import { createContext, use } from 'react';
import type { CreateContext, CreateKind } from './create';

export const Context = createContext<((kind: CreateKind, context?: CreateContext) => void) | null>(null);

export function useCreate() {
  const create = use(Context);
  if (!create) throw new Error('useCreate needs a CreateProvider');
  return create;
}
