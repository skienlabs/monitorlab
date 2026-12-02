import { createContext, ReactNode, useContext } from "react";
import { api } from "./api";
import { usePoll } from "./components/ui";
import type { Server, Tag } from "./types";

interface Ctx {
  servers: Server[] | null;
  error: string | null;
  reload: () => Promise<void>;
  tags: Tag[];
  reloadTags: () => Promise<void>;
}

const C = createContext<Ctx>({ servers: null, error: null, reload: async () => {}, tags: [], reloadTags: async () => {} });
export const useServers = () => useContext(C);

/** Server list shared by the navigation rail and the overview, refreshed every 10s. */
export function ServersProvider({ children }: { children: ReactNode }) {
  const { data, error, reload } = usePoll(() => api<Server[]>("/servers"), [], 5_000);
  const t = usePoll(() => api<Tag[]>("/tags").catch(() => [] as Tag[]), [], 15_000);
  return <C.Provider value={{ servers: data, error, reload, tags: t.data ?? [], reloadTags: t.reload }}>{children}</C.Provider>;
}

/** Number of active alerts visible to the user, refreshed every 20s. */
export function useAlertCount() {
  const { data } = usePoll(() => api<unknown[]>("/alerts?state=active").catch(() => []), [], 20_000);
  return data?.length ?? 0;
}
