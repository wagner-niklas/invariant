// Long lists start short.
import { useState } from 'react';
import { Button } from '@/components/ui/button';
import { fmtNum } from '@/lib/format';

/** The first rows of a list, and a button for the next ones while there are any. */
export function useMore<T>(list: T[], step = 100) {
  const [limit, setLimit] = useState(step);
  const left = list.length - limit;
  return { shown: list.slice(0, limit), more: left > 0 && <Button title={`Shows the next ${fmtNum(Math.min(step, left))}`} type="button" variant="outline" size="sm" className="my-2 self-center" onClick={() => setLimit(limit + step)}>Show more ({fmtNum(left)} left)</Button> };
}
