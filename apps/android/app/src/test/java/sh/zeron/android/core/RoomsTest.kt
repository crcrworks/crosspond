package sh.zeron.android.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.zeron_core.BotSummary
import uniffi.zeron_core.ChatIndicator
import uniffi.zeron_core.RoomParticipant
import uniffi.zeron_core.SessionRow

class RoomsTest {
    private fun participant(bot: String, name: String = bot, status: String = "member", active: Boolean = true) =
        RoomParticipant(botId = bot, name = name, status = status, isActive = active, invitedBy = "person", leftReason = null)

    private fun room(
        id: String,
        participants: List<RoomParticipant> = emptyList(),
        isRoom: Boolean = true,
        parent: String? = null,
        last: Long = 0,
    ) = SessionRow(
        id = id, revision = 0u, title = id, hasTitle = true, preview = null, project = null,
        deviceId = "mac", deviceName = null, deviceOnline = true, isCloud = false,
        harness = null, harnessLabel = null, model = null, modelLabel = null, reasoning = null,
        branch = null, cwd = null, indicator = ChatIndicator.IDLE, hostIndicator = ChatIndicator.IDLE,
        workingSinceMs = null, lastActivityMs = last, timeLabel = "", createdAtMs = 0,
        unseen = false, unreadCount = 0u, runningSubagents = 0u, workingSideChats = 0u,
        archived = false, pinned = false, sectionId = null, pullRequest = null, sendState = null,
        parentChatId = parent, delegated = false, waitingOn = emptyList(), waitingSinceMs = null,
        childAsks = false, roomGen = 2u, sleepUntilMs = null, wokeAtMs = null, waitsOnProcess = false,
        botId = null, isPlainSession = true, isBotConversation = false, isBotUserChat = false,
        isBotChildThread = false, empty = false, participants = participants, isRoom = isRoom,
    )

    private fun bot(id: String, name: String = id, description: String? = null, archived: Boolean = false) = BotSummary(
        botId = id, name = name, handle = id, deviceId = "mac", homePath = null,
        conversationChatId = null, harness = "claude-code", model = null, reasoning = null,
        description = description, archived = archived, createdAtMs = 0, updatedAtMs = null,
    )

    @Test
    fun a_rooms_row_overlaps_up_to_three_active_participant_avatars() {
        val row = room("r1", listOf(
            participant("ada", status = "member", active = true),
            participant("bo", status = "invited", active = true),
            participant("cy", status = "member", active = true),
            participant("dee", status = "member", active = true),
            participant("old", status = "left", active = false),
        ))
        assertEquals(listOf("ada", "bo", "cy"), RoomRules.avatarSeeds(row))
        assertEquals(listOf("ada", "bo", "cy", "dee"), RoomRules.active(row).map { it.botId })
    }

    @Test
    fun only_live_bots_not_already_active_can_be_invited() {
        val row = room("r1", listOf(participant("ada"), participant("left", status = "left", active = false)))
        val candidates = RoomRules.inviteCandidates(listOf(bot("ada"), bot("bo"), bot("old", archived = true), bot("left")), row)
        assertEquals(listOf("bo", "left"), candidates.map { it.botId })
    }

    @Test
    fun a_bot_profile_lists_the_rooms_it_takes_part_in_newest_first() {
        val rows = listOf(
            room("old", listOf(participant("ada")), last = 10),
            room("new", listOf(participant("ada"), participant("bo")), last = 30),
            room("invited-only", listOf(participant("ada", status = "left", active = false)), last = 50),
            room("other", listOf(participant("bo")), last = 60),
            room("thread", listOf(participant("ada")), isRoom = false, parent = "old", last = 70),
        )
        assertEquals(listOf("new", "old"), RoomRules.roomsOfBot("ada", rows).map { it.id })
    }

    @Test
    fun legacy_bot_chats_are_rooms_too() {
        val legacy = room("chat-bot", listOf(participant("ada")), isRoom = true)
        val child = room("thread", listOf(participant("ada")), isRoom = false, parent = "chat-bot")
        assertTrue(RoomRules.listsAmongRooms(legacy))
        assertFalse(RoomRules.listsAmongRooms(child))
    }

    @Test
    fun the_directory_shows_descriptions_and_room_counts() {
        val rows = listOf(room("r1", listOf(participant("ada")), last = 1))
        val directory = botDirectoryRows(
            bots = listOf(bot("ada", "Ada", "Plans releases."), bot("bo", "Bo", null), bot("old", "Old", null, archived = true)),
            rows = rows,
            deviceName = { "Studio" },
        )
        assertEquals(listOf("ada", "bo"), directory.map { it.id })
        assertEquals("Plans releases.", directory[0].summary)
        assertEquals(1, directory[0].roomCount)
        assertEquals("@bo", directory[1].summary)
        assertEquals(listOf("ada"), botDirectoryRowsMatching(directory, "releases").map { it.id })
    }

    @Test
    fun participant_status_words_read_sensibly() {
        assertEquals("Invited", participantStatusLabel("invited"))
        assertEquals("Member", participantStatusLabel("member"))
        assertEquals("Left", participantStatusLabel("left"))
        assertEquals("Kicked", participantStatusLabel("kicked"))
    }
}
