package sh.zeron.android.core

import uniffi.zeron_core.BotSummary
import uniffi.zeron_core.RoomParticipant
import uniffi.zeron_core.SessionRow

/**
 * Room-list rules shared with iOS (issue #917, Unit 8): a room is an ordinary
 * top-level chat, the person is implicitly in it and bots are participants.
 * Kept pure so they can be checked without a host.
 */
object RoomRules {
    const val MAX_ROW_AVATARS = 3

    /** Active participants: invited or member. */
    fun active(row: SessionRow): List<RoomParticipant> = row.participants.filter { it.isActive }

    /** Active participant avatars a room row overlaps, seeded by bot id. */
    fun avatarSeeds(row: SessionRow, limit: Int = MAX_ROW_AVATARS): List<String> =
        active(row).take(limit.coerceAtLeast(0)).map { it.botId }

    /** Live bots that are not yet active in the room. */
    fun inviteCandidates(bots: List<BotSummary>, row: SessionRow?): List<BotSummary> {
        val active = row?.participants?.filter { it.isActive }?.map { it.botId }?.toSet().orEmpty()
        return bots.filter { !it.archived && it.botId !in active }
    }

    /** Every top-level room row, legacy bot chats included; threads and side chats stay out. */
    fun listsAmongRooms(row: SessionRow): Boolean = row.isRoom

    /** Rooms a bot takes an active part in, most recent activity first. */
    fun roomsOfBot(botId: String, rows: List<SessionRow>): List<SessionRow> =
        rows.filter { row ->
            row.isRoom && row.participants.any { it.botId == botId && it.isActive }
        }.sortedWith(compareByDescending<SessionRow> { it.lastActivityMs }.thenBy { it.id })
}

/** One row of the Bots directory. */
data class BotDirectoryRow(
    val id: String,
    val name: String,
    val handle: String,
    val summary: String,
    val deviceName: String,
    val roomCount: Int,
    val archived: Boolean,
)

fun botDirectoryRows(
    bots: List<BotSummary>,
    rows: List<SessionRow>,
    deviceName: (String) -> String,
    includeArchived: Boolean = false,
): List<BotDirectoryRow> = bots.filter { includeArchived || !it.archived }.map { bot ->
    val description = bot.description?.trim().orEmpty()
    BotDirectoryRow(
        id = bot.botId,
        name = bot.name,
        handle = bot.handle,
        summary = description.ifEmpty { "@${bot.handle}" },
        deviceName = deviceName(bot.deviceId),
        roomCount = RoomRules.roomsOfBot(bot.botId, rows).size,
        archived = bot.archived,
    )
}

fun botDirectoryRowsMatching(rows: List<BotDirectoryRow>, query: String): List<BotDirectoryRow> {
    val q = query.trim().lowercase()
    if (q.isEmpty()) return rows
    return rows.filter {
        it.name.lowercase().contains(q) || it.handle.lowercase().contains(q) || it.summary.lowercase().contains(q)
    }
}

/** A room participant's status word. */
fun participantStatusLabel(status: String): String = when (status) {
    "invited" -> "Invited"
    "member" -> "Member"
    "left" -> "Left"
    "kicked" -> "Kicked"
    else -> status
}
