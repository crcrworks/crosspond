import UIKit

/// The Bot Dashboard's reading of a bot's conversations (issue #425, #496).
///
/// The rows themselves come from the synced chat registry
/// (`CoreClient.botConversations`) and the host's ledgers (tasks and
/// automations). This file only turns their wire statuses into the words and
/// glyphs the page shows, so the rules can be checked without a host — the
/// same split `BotInfoFormat` keeps for the info sheet.
enum BotDashboardFormat {
    // MARK: Conversations

    /// A conversation row's glyph. Unseen settles read as a check, so the
    /// Dashboard says what still needs looking at.
    static func conversationGlyph(indicator: ChatIndicator, unseen: Bool) -> StatusGlyph.Kind {
        switch indicator {
        case .working, .waiting:
            return .spinner
        case .awaitingInput:
            return .dot(StatusTone.input)
        case .errored:
            return .dot(Palette.danger)
        case .completed:
            return unseen ? .check(StatusTone.done) : .dot(StatusTone.done)
        case .idle:
            return .dot(StatusTone.idle)
        }
    }

    /// What the row's trailing edge says; nil where the row is quiet (no
    /// count of its own to say).
    static func conversationWord(_ conversation: BotConversationSummary) -> String? {
        switch conversation.indicator {
        case .working, .waiting: return "Working"
        case .awaitingInput: return "Needs input"
        case .errored: return "Failed"
        case .completed: return conversation.unseen ? "New" : nil
        case .idle: return nil
        }
    }

    /// "Main conversation · claude-code @ Studio · 34m": what the chat is to
    /// the bot first, then where it runs, then when it last moved. An
    /// archived chat says so instead of its age.
    static func conversationSubtitle(
        _ conversation: BotConversationSummary,
        deviceName: String
    ) -> String {
        var parts: [String] = []
        if conversation.isMainConversation {
            parts.append("Main conversation")
        }
        if let harness = conversation.harness, !harness.isEmpty {
            parts.append(deviceName.isEmpty ? harness : "\(harness) @ \(deviceName)")
        } else if !deviceName.isEmpty {
            parts.append(deviceName)
        }
        if conversation.archived {
            parts.append("archived")
        } else if !conversation.timeLabel.isEmpty {
            parts.append(conversation.timeLabel)
        }
        return parts.joined(separator: " · ")
    }

    /// A conversation's title, with the engine's placeholder ("New session")
    /// read as what it is on this page: a chat with nothing said in it yet.
    static func conversationTitle(_ conversation: BotConversationSummary) -> String {
        let title = conversation.title.trimmingCharacters(in: .whitespacesAndNewlines)
        if conversation.hasTitle, !title.isEmpty { return title }
        return "New conversation"
    }

    /// The title announced to VoiceOver: the chat's name and what it is to
    /// the bot.
    static func conversationAccessibilityLabel(_ conversation: BotConversationSummary) -> String {
        var parts = [conversationTitle(conversation)]
        if conversation.isMainConversation { parts.append("Main conversation") }
        if conversation.archived { parts.append("Archived") }
        if let word = conversationWord(conversation) { parts.append(word) }
        return parts.joined(separator: ", ")
    }

    // MARK: Sections

    /// What the conversations card says when the bot has none yet — a bot
    /// whose host has not made its main conversation (the `+` makes the next
    /// one).
    static let noConversations = "No conversations yet."
    static let noTasks = "No open tasks."
    static let noAutomations = "No automations."

    /// The device a bot's ledgers are read from, in words: its own device
    /// name, or the id when the registry does not name it (never blank).
    static func hostName(_ name: String?, id: String) -> String {
        if let name, !name.isEmpty { return name }
        return id.isEmpty ? "" : id
    }
}
