// Which cards over the graph are minimized. It stays that way for the next node and the next visit.
import { create } from 'zustand';
import { persist } from 'zustand/middleware';

interface Folded { legend: boolean; details: boolean }
export const useFolded = create<Folded>()(persist((): Folded => ({ legend: false, details: false }), { name: 'inv.graph' }));
export const fold = (patch: Partial<Folded>) => useFolded.setState(patch);
