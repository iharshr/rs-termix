// What is to be uploaded, from a file field or a drop. Files are only named
// here and never read: the browser streams each one when it is sent.
export type Picked = { path: string; kind: 'file' | 'folder'; file?: File };
export type Selection = { picked: Picked[]; skipped: number };

/** The most entries one upload may plan. */
export const CAP = 50_000;
// The runtime refuses a whole plan for one of these.
const usable = (name: string) => !/[\p{Cc}]/u.test(name);

export class TooMany extends Error {
  constructor() {
    super(`An upload can hold at most ${CAP.toLocaleString()} items.`);
  }
}

/** Both file fields: a folder field gives paths, a file field only names. */
export function fromInput(files: Iterable<File>): Selection {
  const out: Selection = { picked: [], skipped: 0 };
  const folders = new Set<string>();
  for (const file of files) {
    const path = file.webkitRelativePath || file.name;
    const parts = path.split('/');
    if (!parts.every(usable)) {
      out.skipped++;
      continue;
    }
    for (let depth = 1; depth < parts.length; depth++) {
      const folder = parts.slice(0, depth).join('/');
      if (folders.has(folder)) continue;
      folders.add(folder);
      out.picked.push({ path: folder, kind: 'folder' });
    }
    out.picked.push({ path, kind: 'file', file });
    if (out.picked.length > CAP) throw new TooMany();
  }
  return out;
}

/** Call inside the drop handler: the items are gone once it has returned. */
export function fromDrop(data: DataTransfer): Promise<Selection> {
  const entries: FileSystemEntry[] = [];
  const plain: File[] = [];
  for (const item of data.items) {
    if (item.kind !== 'file') continue;
    const entry = item.webkitGetAsEntry?.();
    if (entry) entries.push(entry);
    else {
      const file = item.getAsFile();
      if (file) plain.push(file);
    }
  }
  return walk(entries, plain);
}

async function walk(entries: FileSystemEntry[], plain: File[]) {
  const out = fromInput(plain);
  const queue = entries.map((entry) => ({ entry, path: entry.name }));
  for (let i = 0; i < queue.length; i++) {
    const { entry, path } = queue[i];
    if (!usable(entry.name)) {
      out.skipped++;
      continue;
    }
    try {
      if (entry.isDirectory) {
        const reader = (entry as FileSystemDirectoryEntry).createReader();
        // Read in batches, until an empty one.
        for (;;) {
          const batch = await new Promise<FileSystemEntry[]>((done, fail) =>
            reader.readEntries(done, fail),
          );
          if (!batch.length) break;
          for (const child of batch)
            queue.push({ entry: child, path: `${path}/${child.name}` });
          if (queue.length > CAP) throw new TooMany();
        }
        out.picked.push({ path, kind: 'folder' });
      } else {
        const file = await new Promise<File>((done, fail) =>
          (entry as FileSystemFileEntry).file(done, fail),
        );
        out.picked.push({ path, kind: 'file', file });
      }
    } catch (error) {
      if (error instanceof TooMany) throw error;
      out.skipped++;
    }
    if (out.picked.length > CAP) throw new TooMany();
  }
  return out;
}
