import { toast } from 'sonner'
import type { BotOpenRequest } from '../../../../shared/window-ownership/bot-open-request'
import { botErrorMessage } from '@/components/bots/bot-presentation'
import { openBotChatTab, startAndOpenBotChat } from '@/components/bots/bot-session-open'
import { openBotConnectorsTab, openBotSettings } from '@/components/bots/bot-settings-open'
import { openBotItem } from '@/components/bots/items/bot-item-open'
import { openBotHome, readHostBots, refreshBotHost, startBotSession } from '@/lib/bot-catalog'
import { useAppStore } from '@/store/index'

async function resolveTargetBot(request: BotOpenRequest) {
  const find = () => readHostBots(request.hostId).find((entry) => entry.id === request.botId)
  const existing = find()
  if (existing) {
    return existing
  }
  await refreshBotHost(request.hostId).catch(() => {})
  return find() ?? null
}

async function applyBotOpenRequest(request: BotOpenRequest): Promise<void> {
  const bot = await resolveTargetBot(request)
  if (!bot) {
    return
  }
  switch (request.target.kind) {
    case 'chat':
      await openBotChatTab(bot, request.target.sessionId)
      return
    case 'newChat':
      startAndOpenBotChat(
        bot,
        () => startBotSession(bot, { agent: bot.agent }),
        (error) => toast.error(botErrorMessage(error))
      )
      return
    case 'item':
      openBotHome(bot)
      openBotItem(bot, request.target.uid)
      return
    case 'settings':
      openBotSettings(bot.id)
      return
    case 'connectors':
      openBotConnectorsTab(bot)
      return
    case 'people': {
      if (openBotHome(bot)) {
        const store = useAppStore.getState()
        store.setRightSidebarTab('bot-people')
        store.setRightSidebarOpen(true)
      }
    }
  }
}

/** Listen in any full window for cross-window bot open requests routed by main. */
export function installBotOpenRoutingListener(unsubs: (() => void)[]): void {
  if (typeof window === 'undefined') {
    return
  }
  const onBotOpen = window.api?.ownership?.onBotOpen
  if (onBotOpen) {
    unsubs.push(
      onBotOpen((request) => {
        void applyBotOpenRequest(request)
      })
    )
  }
  const consumePending = window.api?.ownership?.consumePendingBotOpen
  if (consumePending) {
    void consumePending()
      .then((pending) => {
        if (pending) {
          void applyBotOpenRequest(pending)
        }
      })
      .catch(() => {})
  }
}
