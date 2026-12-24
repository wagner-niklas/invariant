import '@/lib/theme'; // First, so the theme applies before anything renders.
import '@/lib/input-method';
import '@/index.css';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from '@/app/app';

createRoot(document.getElementById('root')!).render(<StrictMode><App /></StrictMode>);
