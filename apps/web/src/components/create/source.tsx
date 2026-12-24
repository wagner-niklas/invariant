import { useNavigate } from '@tanstack/react-router';
import type { FormProps } from '@/components/create/create';
import { SourceForm } from '@/components/source-form';

/** Connects a source and goes on to choosing its tables. */
export default function NewSource({ onDone }: FormProps) {
  const navigate = useNavigate();
  return <SourceForm source={null} onDone={(id) => { onDone(); void navigate({ to: '/sources', search: { source: id } }); }} />;
}
