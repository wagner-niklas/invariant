// shadcn's Data Table: TanStack Table for sorting, searching, filtering and paging, drawn with
// shadcn's Table.
import { columnFilteringFeature, columnVisibilityFeature, createFilteredRowModel, createPaginatedRowModel, createSortedRowModel, globalFilteringFeature, rowPaginationFeature, rowSortingFeature, sortFn_alphanumeric, sortFn_basic, tableFeatures, useTable, type ColumnDef, type RowData } from '@tanstack/react-table';
import { cn } from 'cn';
import { ArrowDown, ArrowUp, ChevronLeft, ChevronRight, ChevronsUpDown, Columns3 } from 'lucide-react';
import { Fragment, useEffect, useMemo, type ReactNode } from 'react';
import { Choice, type Option } from '@/components/form';
import { Panel, SearchInput, Toolbar } from '@/components/page';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { fmtNum } from '@/lib/format';

const features = tableFeatures({
  columnFilteringFeature, globalFilteringFeature, columnVisibilityFeature, rowSortingFeature, rowPaginationFeature,
  filteredRowModel: createFilteredRowModel(), sortedRowModel: createSortedRowModel(), paginatedRowModel: createPaginatedRowModel(),
  sortFns: { alphanumeric: sortFn_alphanumeric, basic: sortFn_basic },
});

export interface Column<T> {
  id: string;
  title: string;
  /** What to show in the header in place of the title. */
  header?: ReactNode | ((found: T[]) => ReactNode);
  cell: (row: T) => ReactNode;
  /** What the column is sorted by. Without it the column cannot be sorted. Times are best given as ISO text. */
  value?: (row: T) => string | number | null | undefined;
  align?: 'right';
  className?: string;
}
export interface Filter<T> { id: string; label: string; options: Option[]; match: (row: T, value: string) => boolean }

interface Props<T> {
  rows: T[]; columns: Column<T>[]; rowId: (row: T, index: number) => string;
  /** The text a search looks through. Without it there is no search field. */
  search?: (row: T) => string; searchLabel?: string; filters?: Filter<T>[];
  /** Said when nothing is found or there are no rows. */
  empty?: string;
  sort?: { id: string; desc?: boolean }; pageSize?: number; /** Lets people hide columns. */ hideable?: boolean;
  rowClassName?: (row: T) => string | undefined;
  /** What opens below a row, or nothing while it is closed. */ detail?: (row: T) => ReactNode;
  /** Without a card of its own, for a table inside one. */ bare?: boolean; footer?: ReactNode;
  title?: ReactNode; description?: ReactNode; actions?: ReactNode; tableClassName?: string; /** More controls beside the search. */ toolbar?: ReactNode;
}

const PAGE_SIZES = [25, 50, 100, 250] as const;

export function DataTable<T extends RowData>({ rows, columns, rowId, search, searchLabel = 'Search', filters = [], empty = 'Nothing matches.', sort, pageSize = 25, hideable, rowClassName, title, description, actions, tableClassName, toolbar, detail, bare, footer }: Props<T>) {
  const byId = new Map(columns.map((c) => [c.id, c]));
  // Filters get columns of their own, which are never drawn.
  const defs = useMemo((): ColumnDef<typeof features, T>[] => [
    ...columns.map((c): ColumnDef<typeof features, T> => ({
      id: c.id, accessorFn: (row: T) => c.value?.(row) ?? undefined, enableSorting: !!c.value, sortUndefined: 'last', enableHiding: c !== columns[0] && !!c.title,
      sortFn: (a, b, id) => { const x = a.getValue(id), y = b.getValue(id); return typeof x === 'number' && typeof y === 'number' ? sortFn_basic(a, b, id) : sortFn_alphanumeric(a, b, id); },
    })),
    ...filters.map((f): ColumnDef<typeof features, T> => ({ id: `filter:${f.id}`, accessorFn: () => undefined, enableSorting: false, enableHiding: false, filterFn: (row, _, value) => f.match(row.original, value as string) })),
  ], [columns, filters]);
  const table = useTable({
    features, data: rows, columns: defs, getRowId: rowId, autoResetPageIndex: false, enableSortingRemoval: !sort,
    // The search reads the whole row at once, so one column stands for all of them.
    getColumnCanGlobalFilter: (column) => column.id === columns[0]?.id,
    globalFilterFn: (row, _, value) => (search?.(row.original) ?? '').toLowerCase().includes(String(value).trim().toLowerCase()),
    initialState: { sorting: sort ? [{ id: sort.id, desc: !!sort.desc }] : [], pagination: { pageIndex: 0, pageSize } },
  });
  const { pagination, globalFilter, columnFilters } = table.state;
  const found = table.getFilteredRowModel().rows.length, pages = Math.max(1, table.getPageCount());
  // Live updates keep the page someone is on, unless it is gone.
  useEffect(() => { if (pagination.pageIndex >= pages) table.setPageIndex(pages - 1); }, [pagination.pageIndex, pages, table]);
  const narrowed = found !== rows.length;
  const first = () => table.setPageIndex(0);
  const some = rows.length > 8 || narrowed; // a handful of rows needs no search
  const headerOf = (c: Column<T>) => (typeof c.header === 'function' ? c.header(table.getFilteredRowModel().rows.map((r) => r.original)) : c.header ?? (c.title || null));
  const visible = columns.filter((c) => table.getColumn(c.id)?.getIsVisible());

  const controls = ((some && (search || filters.length > 0)) || hideable || toolbar) && (
    <Toolbar>
      {some && search && <SearchInput label={searchLabel} value={globalFilter ?? ''} onValueChange={(v) => { table.setGlobalFilter(v); first(); }} />}
      {some && filters.map((f) => <Choice key={f.id} label={f.label} value={(columnFilters.find((x) => x.id === `filter:${f.id}`)?.value as string) ?? ''} options={f.options} onValueChange={(v) => { table.getColumn(`filter:${f.id}`)?.setFilterValue(v || undefined); first(); }} />)}
      {toolbar}
      {hideable && (
        <DropdownMenu>
          <DropdownMenuTrigger asChild><Button title="Choose which columns are shown" variant="outline" size="sm" className="ml-auto"><Columns3 />Columns</Button></DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="max-h-80 w-auto">
            {table.getAllLeafColumns().filter((c) => c.getCanHide() && byId.has(c.id)).map((c) => (
              <DropdownMenuCheckboxItem key={c.id} checked={c.getIsVisible()} onCheckedChange={(on) => c.toggleVisibility(on)} onSelect={(e) => e.preventDefault()}>{byId.get(c.id)!.title}</DropdownMenuCheckboxItem>
            ))}
          </DropdownMenuContent>
        </DropdownMenu>
      )}
    </Toolbar>
  );

  const grid = (
    <>
      {(title || bare) && controls && <div className="px-4 pb-2">{controls}</div>}
      <Table className={tableClassName}>
        <TableHeader>
          <TableRow className="hover:bg-transparent">
            {visible.map((c) => {
              const column = table.getColumn(c.id)!, sorted = column.getIsSorted();
              const Icon = sorted === 'asc' ? ArrowUp : sorted === 'desc' ? ArrowDown : ChevronsUpDown;
              return (
                <TableHead key={c.id} aria-sort={sorted ? (sorted === 'asc' ? 'ascending' : 'descending') : undefined} className={cn(c.align === 'right' && 'text-right', c.className)}>
                  {column.getCanSort() ? (
                    <Button title={`${sorted === 'asc' ? 'Sorted upwards' : sorted === 'desc' ? 'Sorted downwards' : 'Not sorted by this'}. Click to change${c.title ? ` the order by ${c.title}` : ''}.`} type="button" variant="ghost" size="sm" className={cn('group h-7 px-2', c.align === 'right' ? '-mr-2' : '-ml-2')} onClick={() => { column.toggleSorting(undefined, false); first(); }}>
                      {headerOf(c)}<Icon className={cn('size-3.5!', !sorted && 'text-muted-foreground/60')} />
                    </Button>
                  ) : headerOf(c)}
                </TableHead>
              );
            })}
          </TableRow>
        </TableHeader>
        <TableBody>
          {table.getRowModel().rows.map((row) => {
            const open = detail?.(row.original);
            return (
              <Fragment key={row.id}>
                <TableRow className={cn(open && 'border-b-0', rowClassName?.(row.original))}>
                  {visible.map((c) => <TableCell key={c.id} className={cn(c.align === 'right' && 'text-right tabular-nums', c.className)}>{c.cell(row.original)}</TableCell>)}
                </TableRow>
                {open && <TableRow className="hover:bg-transparent"><TableCell colSpan={visible.length} className="whitespace-normal"><div className="px-2 pt-1 pb-3">{open}</div></TableCell></TableRow>}
              </Fragment>
            );
          })}
          {!found && <TableRow className="hover:bg-transparent"><TableCell colSpan={visible.length} className="text-muted-foreground py-10 text-center">{empty}</TableCell></TableRow>}
        </TableBody>
      </Table>
      {(rows.length > Math.min(pageSize, PAGE_SIZES[0]) || narrowed) && (
        <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2 border-t px-4 py-2">
          <p role="status" className="text-muted-foreground text-xs tabular-nums">{narrowed ? `${fmtNum(found)} of ${fmtNum(rows.length)} rows` : `${fmtNum(rows.length)} rows`}</p>
          {found > Math.min(pageSize, PAGE_SIZES[0]) && (
            <div className="flex items-center gap-2 text-xs">
              <Choice title="How many rows each page of the table shows" size="sm" label="Rows per page" value={String(pagination.pageSize)} options={PAGE_SIZES.map((n) => ({ value: String(n), label: `${n} per page` }))} onValueChange={(v) => { table.setPageSize(Number(v)); first(); }} />
              <span className="px-1 whitespace-nowrap tabular-nums">Page {fmtNum(pagination.pageIndex + 1)} of {fmtNum(pages)}</span>
              <Button title="Previous page" type="button" variant="outline" size="icon-sm" aria-label="Previous page" disabled={!table.getCanPreviousPage()} onClick={() => table.previousPage()}><ChevronLeft /></Button>
              <Button title="Next page" type="button" variant="outline" size="icon-sm" aria-label="Next page" disabled={!table.getCanNextPage()} onClick={() => table.nextPage()}><ChevronRight /></Button>
            </div>
          )}
        </div>
      )}
      {footer && <div className="text-muted-foreground border-t px-4 py-3 text-xs">{footer}</div>}
    </>
  );
  if (bare) return grid;
  const panel = <Panel flush title={title} description={description} actions={actions}>{grid}</Panel>;
  return title || !controls ? panel : <div className="flex min-w-0 flex-col gap-3">{controls}{panel}</div>;
}
