export {
  ApiError,
  bootstrapAuthFromUrl,
  exchangePairCode,
  exchangeToken,
  formatBytes,
  formatDateTime,
  formatShortDate,
  formatUpdatedMeta,
  getActiveScopeFilter,
  getActiveScopeFilterSeq,
  getActiveSpace,
  getActiveSpaceSnapshot,
  getLastUrlBootstrapOutcome,
  resolveReadScopeParam,
  setActiveScopeFilter,
  setActiveSpace,
  subscribeActiveSpace,
} from './api/client';
export {
  extractConflictActualRevision,
  extractConflictCurrent,
  extractUpgradeRequiredError,
  formatApiError,
  isRevisionConflictError,
} from './api/errors';
export { subscribeEvents } from './api/events';
export {
  useScopedErrorChannel,
  useScopedKeyedMutation,
  useScopedMutation,
  useScopedQuery,
} from './api/scopedHooks';

import { coreApi } from './api/coreApi';
import { dataApi } from './api/dataApi';
import { workApi } from './api/workApi';

export const api = {
  ...coreApi,
  ...workApi,
  ...dataApi,
};
