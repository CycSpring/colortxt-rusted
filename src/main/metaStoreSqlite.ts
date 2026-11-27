import Database from "better-sqlite3";
import { app, ipcMain } from "electron";
import { mkdirSync } from "node:fs";
import path from "node:path";
import {
  META_STORE_IPC,
  type MetaStoreDeleteResult,
  type MetaStoreGetAllResult,
  type MetaStoreGetResult,
  type MetaStoreSetResult,
} from "@shared/rustDocIpc";

const DB_FILENAME = "colortxt-ui-meta.db";

/**
 * Lightweight SQLite-backed key-value store (WAL mode) for high-frequency UI
 * metadata (`fileMetaRecords`, `recentFiles`, `session`, etc.) so persistence
 * runs off the renderer main thread.
 */
export class MetaStoreSqlite {
  private readonly dbFilePath: string;
  private db: Database.Database | null = null;
  private stmtGet: Database.Statement<[string], { value: string; updated_at: number }> | null =
    null;
  private stmtSet: Database.Statement<[string, string, number]> | null = null;
  private stmtGetAll: Database.Statement<[], { key: string; value: string }> | null =
    null;
  private stmtDelete: Database.Statement<[string]> | null = null;

  constructor(dbFilePath: string) {
    this.dbFilePath = dbFilePath;
  }

  private ensureOpen(): Database.Database {
    if (this.db) return this.db;
    mkdirSync(path.dirname(this.dbFilePath), { recursive: true });
    const database = new Database(this.dbFilePath);
    database.pragma("journal_mode = WAL");
    database.pragma("synchronous = NORMAL");
    database.pragma("busy_timeout = 5000");
    database.exec(`
      CREATE TABLE IF NOT EXISTS ui_meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL,
        updated_at INTEGER NOT NULL
      );
    `);
    this.db = database;
    this.stmtGet = database.prepare(
      `SELECT value, updated_at FROM ui_meta WHERE key = ?`,
    );
    this.stmtSet = database.prepare(
      `INSERT INTO ui_meta (key, value, updated_at) VALUES (?, ?, ?)
       ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at`,
    );
    this.stmtGetAll = database.prepare(`SELECT key, value FROM ui_meta`);
    this.stmtDelete = database.prepare(`DELETE FROM ui_meta WHERE key = ?`);
    return database;
  }

  get(key: string): MetaStoreGetResult {
    const cleanKey = key.trim();
    if (!cleanKey) {
      return { ok: false, error: "metaStore key is empty" };
    }
    try {
      this.ensureOpen();
      const row = this.stmtGet!.get(cleanKey);
      if (!row) {
        return { ok: true, value: null };
      }
      return { ok: true, value: row.value, updatedAt: row.updated_at };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  set(key: string, value: string): MetaStoreSetResult {
    const cleanKey = key.trim();
    if (!cleanKey) {
      return { ok: false, error: "metaStore key is empty" };
    }
    try {
      this.ensureOpen();
      this.stmtSet!.run(cleanKey, value, Date.now());
      return { ok: true };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  getAll(): MetaStoreGetAllResult {
    try {
      this.ensureOpen();
      const rows = this.stmtGetAll!.all();
      const entries: Record<string, string> = {};
      for (const row of rows) {
        entries[row.key] = row.value;
      }
      return { ok: true, entries };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  delete(key: string): MetaStoreDeleteResult {
    const cleanKey = key.trim();
    if (!cleanKey) {
      return { ok: false, error: "metaStore key is empty" };
    }
    try {
      this.ensureOpen();
      const info = this.stmtDelete!.run(cleanKey);
      return { ok: true, deleted: info.changes > 0 };
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  close(): void {
    if (!this.db) return;
    try {
      this.db.close();
    } catch {
      // ignore close errors during shutdown
    }
    this.db = null;
    this.stmtGet = null;
    this.stmtSet = null;
    this.stmtGetAll = null;
    this.stmtDelete = null;
  }
}

let defaultStore: MetaStoreSqlite | null = null;

export function getMetaStoreSqlite(): MetaStoreSqlite {
  if (!defaultStore) {
    const dbPath = path.join(app.getPath("userData"), DB_FILENAME);
    defaultStore = new MetaStoreSqlite(dbPath);
  }
  return defaultStore;
}

export function closeMetaStoreSqlite(): void {
  defaultStore?.close();
  defaultStore = null;
}

export function registerMetaStoreIpcHandlers(): void {
  ipcMain.removeHandler(META_STORE_IPC.get);
  ipcMain.handle(
    META_STORE_IPC.get,
    async (_evt, rawKey: unknown): Promise<MetaStoreGetResult> => {
      if (typeof rawKey !== "string") {
        return { ok: false, error: "invalid metaStore key" };
      }
      return getMetaStoreSqlite().get(rawKey);
    },
  );

  ipcMain.removeHandler(META_STORE_IPC.set);
  ipcMain.handle(
    META_STORE_IPC.set,
    async (_evt, payload: unknown): Promise<MetaStoreSetResult> => {
      if (!payload || typeof payload !== "object") {
        return { ok: false, error: "invalid metaStore set payload" };
      }
      const p = payload as Record<string, unknown>;
      if (typeof p.key !== "string" || typeof p.value !== "string") {
        return { ok: false, error: "metaStore key and value must be strings" };
      }
      return getMetaStoreSqlite().set(p.key, p.value);
    },
  );

  ipcMain.removeHandler(META_STORE_IPC.getAll);
  ipcMain.handle(
    META_STORE_IPC.getAll,
    async (): Promise<MetaStoreGetAllResult> => {
      return getMetaStoreSqlite().getAll();
    },
  );

  ipcMain.removeHandler(META_STORE_IPC.delete);
  ipcMain.handle(
    META_STORE_IPC.delete,
    async (_evt, rawKey: unknown): Promise<MetaStoreDeleteResult> => {
      if (typeof rawKey !== "string") {
        return { ok: false, error: "invalid metaStore key" };
      }
      return getMetaStoreSqlite().delete(rawKey);
    },
  );
}
