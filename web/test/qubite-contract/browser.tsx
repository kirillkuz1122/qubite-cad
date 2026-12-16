import { createRoot } from 'react-dom/client';
import { useLayoutEffect, useRef, useSyncExternalStore } from 'react';
import {
  createRootRoute, createRoute, createRouter, Link, Outlet, RouterProvider,
} from '@tanstack/react-router';
import { createQubiteClient } from '@qubite/api-client';
import { LookProvider, useLook } from '@qubite/ui';
import { EdgeBack, EDGE_BACK_MIN, EDGE_BACK_MAX } from '@pinned/EdgeBack';
import { canGoBackInApp, trackAppBack } from '@pinned/app-history';
import '@qubite/ui/styles.css';
import '@pinned/app.css';
import '../../workbench.css';
import './fixture.css';
import { mountQubiteCadRoute } from '../../qubite-host.mjs';

const ACCOUNT_A = '00000000-0000-4000-8000-000000000001';
let account: string | null = ACCOUNT_A;
let mismatchCount = 0;
const identityEvent = 'fixture:identity';
const grantEvent = 'fixture:grant';
const subscribe = (callback: () => void) => {
  window.addEventListener(identityEvent, callback);
  return () => window.removeEventListener(identityEvent, callback);
};
const currentIdentity = () => account;
function setIdentity(next: string | null) {
  account = next;
  window.dispatchEvent(new Event(identityEvent));
}

const api = createQubiteClient({
  account: () => account ?? undefined,
  onAccountMismatch() {
    mismatchCount += 1;
    setIdentity(null);
  },
});

function result(reply) {
  if (!reply.response.ok) {
    throw new Error(reply.error?.message ?? 'Запрос хоста отклонён.');
  }
  return reply.data;
}

function Cad({ project, identity }: { project: string; identity: string }) {
  const surface = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = surface.current!;
    let grantRequest: AbortController | null = null;
    const path = { project };
    const route = mountQubiteCadRoute(element, {
      // Neither a remembered cookie nor an earlier project's grant authorizes this mount.
      access: null,
      request: async (body, { signal }) =>
        result(await api.POST('/api/v1/cad/projects/{project}/kernel', { params: { path }, body, signal })),
      loadProject: async ({ signal }) =>
        result(await api.GET('/api/v1/cad/projects/{project}', { params: { path }, signal })),
      saveProject: async (body, { signal }) =>
        result(await api.PUT('/api/v1/cad/projects/{project}', { params: { path }, body, signal })),
      onDirtyChange(dirty) { element.dataset.dirty = String(dirty); },
    });
    element.dataset.dirty = 'false';
    function invalidate() {
      if (account === identity) return;
      grantRequest?.abort();
      route.setAccess(null);
    }
    async function refresh() {
      grantRequest?.abort();
      const next = new AbortController();
      grantRequest = next;
      try {
        const live = result(await api.GET('/api/modules/{id}', {
          params: { path: { id: 'cad' } }, signal: next.signal, cache: 'no-store',
        }));
        if (!next.signal.aborted && account === identity) {
          route.setAccess(live?.id === 'cad' ? live : null);
          element.dataset.grant = live?.status ?? 'missing';
        }
      } catch {
        if (!next.signal.aborted && account === identity) {
          route.setAccess(null);
          element.dataset.grant = 'refused';
        }
      }
    }
    window.addEventListener(identityEvent, invalidate);
    window.addEventListener(grantEvent, refresh);
    void refresh();
    return () => {
      grantRequest?.abort();
      window.removeEventListener(identityEvent, invalidate);
      window.removeEventListener(grantEvent, refresh);
      route.destroy();
    };
  }, [identity, project]);
  return <div ref={surface} data-testid="cad-surface" data-grant="pending" />;
}

function Project() {
  const { project } = projectRoute.useParams();
  const identity = useSyncExternalStore(subscribe, currentIdentity);
  if (!identity) return <p data-testid="signed-out">Заново выберите аккаунт.</p>;
  return <Cad key={identity + '/' + project} project={project} identity={identity} />;
}
const sectionTitle = (pathname: string) => pathname.startsWith('/cad/') ? 'САПР' : 'Qubite';
const onBack = (key: string) => { if (canGoBackInApp(key)) window.history.back(); };

function Shell() {
  const identity = useSyncExternalStore(subscribe, currentIdentity);
  const { set } = useLook();
  const main = useRef<HTMLDivElement>(null);
  const safePreview = useRef<HTMLDivElement>(null);
  return <>
    <nav aria-label="Тестовые маршруты">
      <Link to="/">Главная</Link>{' '}
      <Link to="/cad/$project" params={{ project: 'mount-a' }}>Кронштейн А</Link>{' '}
      <Link to="/cad/$project" params={{ project: 'mount-b' }}>Кронштейн Б</Link>{' '}
      <button onClick={() => set('theme', 'light')}>Светлая тема</button>{' '}
      <button onClick={() => set('motion', 'less')}>Меньше движения</button>
    </nav>
    {/* EdgeBack clones its supplied ref. This one cannot contain any project DOM, even while held. */}
    <div hidden>
      <div ref={safePreview} data-testid="redacted-preview">Предпросмотр без данных проекта</div>
    </div>
    <div className="fixture-frame">
      <EdgeBack key={identity ?? 'no-session'} main={main} screen={safePreview} titleFor={sectionTitle} onBack={onBack} />
      <div ref={main} className="fixture-main"><Outlet /></div>
    </div>
  </>;
}

const root = createRootRoute({ component: () => <LookProvider><Shell /></LookProvider> });
const home = createRoute({
  path: '/', getParentRoute: () => root,
  component: () => <div className="fixture-home"><h1>Qubite · контракт модуля</h1></div>,
});
const projectRoute = createRoute({ path: '/cad/$project', getParentRoute: () => root, component: Project });
const router = createRouter({ routeTree: root.addChildren([home, projectRoute]) });
trackAppBack(router.history, (path) => path === '/' || path.startsWith('/cad/'));

window.fixture = {
  refreshGrant() { window.dispatchEvent(new Event(grantEvent)); },
  selectAccount: setIdentity,
  mismatches: () => mismatchCount,
  edge: [EDGE_BACK_MIN, EDGE_BACK_MAX],
};
createRoot(document.getElementById('root')!).render(<RouterProvider router={router} />);
