import { useNavigate } from '@tanstack/react-router';
import type { FormProps } from '@/components/create/create';
import { CsvUpload } from '@/components/csv';

/** Uploads files and shows the tables they became. */
export default function CsvForm({ onDone }: FormProps) {
  const navigate = useNavigate();
  return <CsvUpload onDone={(id) => { onDone(); void navigate({ to: '/sources', search: { source: id } }); }} />;
}
