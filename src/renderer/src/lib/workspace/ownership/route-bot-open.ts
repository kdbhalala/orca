import { structuredAgentSessionTabId } from '../../../../../shared/agent-session/view/structured-agent-session-projection'
import type { ExecutionHostId } from '../../../../../shared/execution-host/execution-host'
import type { BotOpenTarget } from '../../../../../shared/window-ownership/bot-open-request'
import { folderWorkspaceKey } from '../../../../../shared/workspace/identity/workspace-scope'
import {
  isTabOwnedByThisWindow,
  isWorkspaceOwnedByThisWindow,
  routeWorkspaceSelectionToOwner
} from './window-ownership-client'

export type RoutableBotHome = {
  readonly id: string
  readonly hostId: ExecutionHostId
  readonly folderWorkspaceId: string
}

/**
 * Route a bot surface open to the window owning the bot's home (or the chat's tab window).
 * Returns false when this window owns the destination so the caller runs its local open path.
 */
export function routeBotOpen(bot: RoutableBotHome, target: BotOpenTarget): boolean {
  const homeWorkspaceKey = folderWorkspaceKey(bot.folderWorkspaceId)
  if (isWorkspaceOwnedByThisWindow(homeWorkspaceKey, bot.hostId)) {
    if (target.kind !== 'chat') {
      return false
    }
    const tabId = structuredAgentSessionTabId(target.sessionId)
    if (isTabOwnedByThisWindow(homeWorkspaceKey, tabId, bot.hostId)) {
      return false
    }
  }

  const openBot = typeof window !== 'undefined' ? window.api?.ownership?.openBot : undefined
  if (!openBot) {
    return false
  }
  void openBot({
    hostId: bot.hostId,
    homeWorkspaceKey,
    botId: bot.id,
    target
  }).catch((error: unknown) => {
    console.warn('[ownership] Failed to route bot open to owner window:', error)
  })
  return true
}

/**
 * Route opening a bot's Home tab when its home workspace is owned by another window.
 * Returns null when this window owns the home so the caller opens it locally.
 */
export async function routeBotHomeTabToOwner(
  bot: RoutableBotHome & { readonly chatSessionId?: string | null },
  resolveSessionId: () => Promise<string | null>,
  isCurrent?: () => boolean
): Promise<boolean | null> {
  const homeWorkspaceKey = folderWorkspaceKey(bot.folderWorkspaceId)
  if (isWorkspaceOwnedByThisWindow(homeWorkspaceKey, bot.hostId)) {
    return null
  }
  const chatSessionId = bot.chatSessionId ?? (await resolveSessionId())
  if (isCurrent?.() === false) {
    return false
  }
  if (chatSessionId && routeBotOpen(bot, { kind: 'chat', sessionId: chatSessionId })) {
    return true
  }
  return routeWorkspaceSelectionToOwner(homeWorkspaceKey, bot.hostId)
}
