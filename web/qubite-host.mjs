import { mountCadWorkbench } from './workbench.mjs';

/**
 * Route-owned CAD adapter. Supply real same-origin application callbacks, not
 * a kernel URL or a client-side impersonation of the server grants.
 *
 * loadProject({signal}) -> null | {document: canonical JSON text, revision}
 * saveProject({document, expectedRevision}, {signal}) -> {revision}
 * The host owns account/project identity, routing, theme tokens and revision
 * conflicts. Recreate this mount when the identity of the route changes.
 */
export function mountQubiteCadRoute(container,{
  access, request, loadProject, saveProject, onDirtyChange, allowLocalFiles=false,
}={}) {
  if(typeof loadProject!=='function'||typeof saveProject!=='function'){
    throw new TypeError('CAD project load/save callbacks are required.');
  }
  return mountCadWorkbench(container,{
    access,request,onDirtyChange,allowLocalFiles,reserveEdge:true,
    project:{load:loadProject,save:saveProject},
  });
}
