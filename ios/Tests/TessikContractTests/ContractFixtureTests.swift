import Foundation
import XCTest
import TessikContract

final class ContractFixtureTests: XCTestCase {
    /// Repository root resolved from this source file's fixed layout:
    /// `ios/Tests/TessikContractTests/ContractFixtureTests.swift` is four
    /// parent levels below the repository root.
    private static let repoRoot: URL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent() // ContractFixtureTests.swift -> TessikContractTests
        .deletingLastPathComponent() // TessikContractTests -> Tests
        .deletingLastPathComponent() // Tests -> ios
        .deletingLastPathComponent() // ios -> repository root

    private func loadFixture(_ name: String) throws -> String {
        let url = Self.repoRoot
            .appendingPathComponent("contract")
            .appendingPathComponent("fixtures")
            .appendingPathComponent(name)
        let data = try Data(contentsOf: url)
        return try XCTUnwrap(String(data: data, encoding: .utf8))
    }

    private func mutateFixture(
        _ name: String,
        mutate: (inout [String: Any]) throws -> Void
    ) throws -> String {
        let fixtureText = try loadFixture(name)
        var object = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(fixtureText.utf8)) as? [String: Any]
        )
        try mutate(&object)
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        return try XCTUnwrap(String(data: data, encoding: .utf8))
    }

    private func assertFixtureBytes(
        _ encodedJSON: String,
        equalsFixture fixtureText: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        XCTAssertEqual(encodedJSON, fixtureText, file: file, line: line)
        XCTAssertEqual(
            Data(encodedJSON.utf8),
            Data(fixtureText.utf8),
            file: file,
            line: line
        )
    }

    private func assertUnknownFieldsIgnored<T: Codable>(
        fixture name: String,
        decode: (String) throws -> T,
        encode: (T) throws -> String,
        mutate: (inout [String: Any]) throws -> Void,
        file: StaticString = #filePath,
        line: UInt = #line
    ) throws {
        let fixtureText = try loadFixture(name)
        var object = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(fixtureText.utf8)) as? [String: Any],
            file: file,
            line: line
        )
        try mutate(&object)
        let mutatedData = try JSONSerialization.data(
            withJSONObject: object,
            options: [.sortedKeys]
        )
        let mutatedText = try XCTUnwrap(
            String(data: mutatedData, encoding: .utf8),
            file: file,
            line: line
        )

        let decoded = try decode(mutatedText)
        assertFixtureBytes(try encode(decoded), equalsFixture: fixtureText, file: file, line: line)
    }

    func testMetaFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("meta.json")
        let meta = try decodeMetaResponse(fixtureText)

        XCTAssertEqual(meta.hubName, "Tessik")
        XCTAssertEqual(meta.protocolVersion, "1.0.0")

        assertFixtureBytes(try encodeMetaResponseJSON(meta), equalsFixture: fixtureText)
    }

    func testErrorFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error.json")
        let envelope = try decodeErrorEnvelope(fixtureText)

        XCTAssertEqual(envelope.error.code.rawValue, "invalid_command")
        XCTAssertEqual(envelope.error.message, "command is invalid")
        XCTAssertEqual(
            envelope.error.requestId,
            "0190d8f0-0000-7000-8000-000000000000"
        )
        XCTAssertFalse(envelope.error.retryable)

        assertFixtureBytes(try encodeErrorEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testErrorWithoutRequestIdFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error_without_request_id.json")
        let envelope = try decodeErrorEnvelope(fixtureText)

        XCTAssertEqual(envelope.error.code.rawValue, "rate_limited")
        XCTAssertEqual(envelope.error.message, "too many requests")
        XCTAssertNil(envelope.error.requestId)
        XCTAssertTrue(envelope.error.retryable)

        assertFixtureBytes(try encodeErrorEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testErrorCodeRawValues() {
        let rawValues = [
            "invalid_command",
            "unauthorized",
            "forbidden",
            "not_found",
            "conflict",
            "protocol_incompatible",
            "rate_limited",
            "unsupported_topic",
            "subscription_limit",
            "range_not_satisfiable",
            "internal",
            "runtime_unavailable",
            "keychain_unavailable",
            "keychain_failure",
            "personal_project_locked",
            "missing_branch",
        ]

        for rawValue in rawValues {
            let code = ErrorCode(rawValue: rawValue)
            XCTAssertNotNil(code, "missing ErrorCode raw value: \(rawValue)")
            XCTAssertEqual(code?.rawValue, rawValue)
        }
    }

    func testResyncReasonRawValues() {
        let rawValues = [
            "record_mismatch",
            "invalid_cursor",
            "cursor_out_of_range",
            "gap_detected",
        ]

        for rawValue in rawValues {
            let reason = ResyncReason(rawValue: rawValue)
            XCTAssertNotNil(reason, "missing ResyncReason raw value: \(rawValue)")
            XCTAssertEqual(reason?.rawValue, rawValue)
        }
    }

    func testSnapshotFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("snapshot.json")
        let snapshot = try decodeSnapshot(fixtureText)

        XCTAssertEqual(snapshot.protocolVersion, "1.0.0")
        XCTAssertEqual(snapshot.recordId, "0190d8f0-0000-7000-8000-000000000000")
        XCTAssertEqual(snapshot.seq, 0)
        XCTAssertEqual(snapshot.hubName, "Tessik")
        XCTAssertTrue(snapshot.projects.isEmpty)
        XCTAssertTrue(snapshot.tasks.isEmpty)
        XCTAssertTrue(snapshot.drones.isEmpty)
        XCTAssertTrue(snapshot.sessions.isEmpty)
        XCTAssertTrue(snapshot.cards.isEmpty)
        XCTAssertTrue(snapshot.devices.isEmpty)
        XCTAssertTrue(snapshot.standingDirections.isEmpty)

        let settings: Settings = snapshot.settings
        XCTAssertNil(settings.hubName)
        let modelRoles = try XCTUnwrap(settings.modelRoles)
        XCTAssertEqual(modelRoles.mind.provider, .deepseek)
        XCTAssertEqual(modelRoles.mind.modelId, "deepseek-v4-flash")
        XCTAssertEqual(modelRoles.mind.thinkingLevel, .high)
        XCTAssertEqual(modelRoles.drone.provider, .deepseek)
        XCTAssertEqual(modelRoles.drone.modelId, "deepseek-v4-flash")
        XCTAssertEqual(modelRoles.drone.thinkingLevel, .high)
        XCTAssertEqual(modelRoles.specialCircumstances.provider, .zai)
        XCTAssertEqual(modelRoles.specialCircumstances.modelId, "glm-5.3-flashx")
        XCTAssertEqual(modelRoles.specialCircumstances.thinkingLevel, .high)
        let overrides = try XCTUnwrap(settings.modelRoleOverrides)
        XCTAssertNil(overrides.mind)
        XCTAssertNil(overrides.drone)
        XCTAssertNil(overrides.specialCircumstances)
        let providerStatus = try XCTUnwrap(settings.providerStatus)
        XCTAssertEqual(providerStatus.count, 2)
        XCTAssertEqual(providerStatus[0].provider, .deepseek)
        XCTAssertFalse(providerStatus[0].configured)
        XCTAssertEqual(providerStatus[0].verification, .unverified)
        XCTAssertEqual(providerStatus[1].provider, .zai)
        XCTAssertFalse(providerStatus[1].configured)
        XCTAssertEqual(providerStatus[1].verification, .unverified)

        assertFixtureBytes(try encodeSnapshotJSON(snapshot), equalsFixture: fixtureText)
    }

    func testRoleAssignmentFixturesRoundTrip() throws {
        let text = try loadFixture("role_assignment.json")
        let assignment = try decodeRoleAssignment(text)
        XCTAssertEqual(assignment.provider, .deepseek)
        XCTAssertEqual(assignment.modelId, "deepseek-v4-flash")
        XCTAssertEqual(assignment.thinkingLevel, .high)
        assertFixtureBytes(try encodeRoleAssignmentJSON(assignment), equalsFixture: text)

        let subMindText = try loadFixture("role_assignment_sub_mind.json")
        let subMind = try decodeRoleAssignment(subMindText)
        XCTAssertEqual(subMind.provider, .localJev)
        XCTAssertEqual(subMind.modelId, "jev-1.14")
        XCTAssertNil(subMind.thinkingLevel)
        let encoded = try encodeRoleAssignmentJSON(subMind)
        XCTAssertFalse(encoded.contains("thinkingLevel"))
        assertFixtureBytes(encoded, equalsFixture: subMindText)
    }

    func testSubMindAnswerFixturesRoundTrip() throws {
        let answeredText = try loadFixture("sub_mind_answer_answered.json")
        let answered = try decodeSubMindAnswer(answeredText)
        XCTAssertEqual(answered.value, "allow")
        XCTAssertEqual(answered.outcome, .answered)
        XCTAssertNil(answered.reason)
        let answeredEncoded = try encodeSubMindAnswerJSON(answered)
        XCTAssertFalse(answeredEncoded.contains("reason"))
        assertFixtureBytes(answeredEncoded, equalsFixture: answeredText)

        let abstainedText = try loadFixture("sub_mind_answer_abstained.json")
        let abstained = try decodeSubMindAnswer(abstainedText)
        XCTAssertEqual(abstained.value, "abstain")
        XCTAssertEqual(abstained.outcome, .abstained)
        XCTAssertEqual(abstained.reason, .providerUnavailable)
        assertFixtureBytes(try encodeSubMindAnswerJSON(abstained), equalsFixture: abstainedText)

        let failedText = try loadFixture("sub_mind_answer_failed.json")
        let failed = try decodeSubMindAnswer(failedText)
        XCTAssertEqual(failed.value, "abstain")
        XCTAssertEqual(failed.outcome, .failed)
        XCTAssertEqual(failed.reason, .schema)
        assertFixtureBytes(try encodeSubMindAnswerJSON(failed), equalsFixture: failedText)

        let reasonFixtures: [(String, SubMindReason)] = [
            ("sub_mind_answer_no_model.json", .noModel),
            ("sub_mind_answer_timeout.json", .timeout),
            ("sub_mind_answer_rate_limited.json", .rateLimited),
            ("sub_mind_answer_key_rejected.json", .keyRejected),
            ("sub_mind_answer_aborted.json", .aborted),
        ]
        for (name, reason) in reasonFixtures {
            let text = try loadFixture(name)
            let answer = try decodeSubMindAnswer(text)
            XCTAssertEqual(answer.value, "abstain")
            XCTAssertEqual(answer.outcome, .abstained)
            XCTAssertEqual(answer.reason, reason)
            assertFixtureBytes(try encodeSubMindAnswerJSON(answer), equalsFixture: text)
        }
    }

    func testModelRoleAssignmentsFixtureRoundTrip() throws {
        let text = try loadFixture("model_role_assignments.json")
        let assignments = try decodeModelRoleAssignments(text)
        XCTAssertEqual(assignments.mind.provider, .deepseek)
        XCTAssertEqual(assignments.mind.modelId, "deepseek-v4-flash")
        XCTAssertEqual(assignments.mind.thinkingLevel, .high)
        XCTAssertEqual(assignments.drone.provider, .deepseek)
        XCTAssertEqual(assignments.drone.modelId, "deepseek-v4-flash")
        XCTAssertEqual(assignments.drone.thinkingLevel, .high)
        XCTAssertEqual(assignments.specialCircumstances.provider, .zai)
        XCTAssertEqual(assignments.specialCircumstances.modelId, "glm-5.3-flashx")
        XCTAssertEqual(assignments.specialCircumstances.thinkingLevel, .high)
        assertFixtureBytes(try encodeModelRoleAssignmentsJSON(assignments), equalsFixture: text)
    }

    func testModelRoleOverridesFixtureRoundTrip() throws {
        let text = try loadFixture("model_role_overrides.json")
        let overrides = try decodeModelRoleOverrides(text)
        XCTAssertNil(overrides.mind)
        XCTAssertNil(overrides.specialCircumstances)
        XCTAssertEqual(overrides.drone?.provider, .zai)
        XCTAssertEqual(overrides.drone?.modelId, "glm-5.3-flashx")
        XCTAssertEqual(overrides.drone?.thinkingLevel, .high)
        assertFixtureBytes(try encodeModelRoleOverridesJSON(overrides), equalsFixture: text)
    }

    func testProviderStatusFixtureRoundTrip() throws {
        let text = try loadFixture("provider_status.json")
        let status = try decodeProviderStatus(text)
        XCTAssertEqual(status.provider, .deepseek)
        XCTAssertTrue(status.configured)
        XCTAssertEqual(status.verification, .verified)
        assertFixtureBytes(try encodeProviderStatusJSON(status), equalsFixture: text)
    }

    func testRoleEnumsWireValues() throws {
        let roles: [(ModelRole, String)] = [
            (.mind, "mind"),
            (.drone, "drone"),
            (.specialCircumstances, "special_circumstances"),
            (.subMind, "sub_mind"),
        ]
        for (role, wire) in roles {
            XCTAssertEqual(role.rawValue, wire)
            XCTAssertEqual(try encodeModelRoleJSON(role), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeModelRole("\"\(wire)\""), role)
        }
        XCTAssertNil(ModelRole(rawValue: "future_role"))

        let levels: [(ThinkingLevel, String)] = [
            (.off, "off"),
            (.minimal, "minimal"),
            (.low, "low"),
            (.medium, "medium"),
            (.high, "high"),
            (.xhigh, "xhigh"),
            (.max, "max"),
            (.auto, "auto"),
        ]
        for (level, wire) in levels {
            XCTAssertEqual(level.rawValue, wire)
            XCTAssertEqual(try encodeThinkingLevelJSON(level), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeThinkingLevel("\"\(wire)\""), level)
        }
        XCTAssertNil(ThinkingLevel(rawValue: "future_level"))
        XCTAssertThrowsError(try decodeThinkingLevel(#""future_level""#))

        let verifications: [(ProviderVerification, String)] = [
            (.verified, "verified"),
            (.rejected, "rejected"),
            (.unverified, "unverified"),
        ]
        for (verification, wire) in verifications {
            XCTAssertEqual(verification.rawValue, wire)
            XCTAssertEqual(try encodeProviderVerificationJSON(verification), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeProviderVerification("\"\(wire)\""), verification)
        }
        XCTAssertNil(ProviderVerification(rawValue: "future_verification"))

        let providers: [(Provider, String)] = [
            (.deepseek, "deepseek"),
            (.zai, "zai"),
            (.localJev, "local_jev"),
        ]
        for (provider, wire) in providers {
            XCTAssertEqual(provider.rawValue, wire)
            XCTAssertEqual(try encodeProviderJSON(provider), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeProvider("\"\(wire)\""), provider)
        }

        let kinds: [(ProjectKind, String)] = [
            (.personal, "personal"),
            (.standard, "standard"),
        ]
        for (kind, wire) in kinds {
            XCTAssertEqual(kind.rawValue, wire)
            XCTAssertEqual(try encodeProjectKindJSON(kind), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeProjectKind("\"\(wire)\""), kind)
        }
        XCTAssertNil(ProjectKind(rawValue: "future_kind"))
        XCTAssertThrowsError(try decodeProjectKind(#""future_kind""#))

        let autonomyLevels: [(AutonomyLevel, String)] = [
            (.ask, "ask"),
            (.localMerge, "local_merge"),
            (.openPr, "open_pr"),
        ]
        for (level, wire) in autonomyLevels {
            XCTAssertEqual(level.rawValue, wire)
            XCTAssertEqual(try encodeAutonomyLevelJSON(level), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeAutonomyLevel("\"\(wire)\""), level)
        }
        XCTAssertNil(AutonomyLevel(rawValue: "future_level"))
        XCTAssertThrowsError(try decodeAutonomyLevel(#""future_level""#))
    }

    func testEventsFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("events.json")
        let response = try decodeEventsResponse(fixtureText)

        XCTAssertEqual(response.events.count, 1)
        let event: Event = try XCTUnwrap(response.events.first)
        XCTAssertEqual(event.seq, 1)
        XCTAssertEqual(event.type, "example_event")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:50:20.617Z")

        let actor: EventActor = event.actor
        let kind: ActorKind = actor.kind
        XCTAssertEqual(kind.rawValue, "host")
        XCTAssertEqual(actor.kind.rawValue, "host")

        let refs: EventRefs = event.refs
        XCTAssertNil(refs.projectId)
        XCTAssertNil(refs.taskId)
        XCTAssertNil(refs.droneId)
        XCTAssertNil(refs.cardId)
        XCTAssertNil(refs.sessionId)

        // EventRefs encodes absent references as explicit nulls, matching the
        // canonical fixture byte-for-byte.
        assertFixtureBytes(try encodeEventsResponseJSON(response), equalsFixture: fixtureText)

        let redecoded = try decodeEventsResponse(try encodeEventsResponse(response))
        XCTAssertEqual(redecoded.events.count, 1)
        let roundTripped = try XCTUnwrap(redecoded.events.first)
        XCTAssertEqual(roundTripped.seq, 1)
        XCTAssertEqual(roundTripped.type, "example_event")
        XCTAssertEqual(roundTripped.actor.kind.rawValue, "host")
        XCTAssertNil(roundTripped.refs.projectId)
        XCTAssertNil(roundTripped.refs.taskId)
        XCTAssertNil(roundTripped.refs.droneId)
        XCTAssertNil(roundTripped.refs.cardId)
        XCTAssertNil(roundTripped.refs.sessionId)
    }

    func testCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        switch request.command {
        case .setHubName(let payload):
            XCTAssertEqual(payload.hubName, "Studio")
        case .answerCard, .withdrawCard, .replyToCard, .markCardRead, .setRoleOverride,
            .clearRoleOverride, .saveProviderKey, .removeProviderKey, .verifyProviderKey,
            .createProject, .updateProject, .setProjectCurvedBinding,
            .clearProjectCurvedBinding, .createRepository, .updateRepository,
            .removeRepository, .setProjectDefaultRepo:
            XCTFail("expected set_hub_name command fixture")
        }

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testAnswerCardCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("answer_card_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .answerCard(let payload) = request.command else {
            XCTFail("expected answer_card command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.actionId, "action_wait")
        XCTAssertNil(payload.answers)

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testAnswerCardCommandAnswersFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("answer_card_command_answers.json")
        let request = try decodeCommandRequest(fixtureText)

        guard case .answerCard(let payload) = request.command else {
            XCTFail("expected answer_card command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.actionId, "action_wait")
        XCTAssertEqual(payload.answers?.count, 1)
        XCTAssertEqual(payload.answers?.first?.name, "q1")
        XCTAssertEqual(payload.answers?.first?.value, "Yes")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testWithdrawCardCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("withdraw_card_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .withdrawCard(let payload) = request.command else {
            XCTFail("expected withdraw_card command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testCommandResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("command_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        switch response.result {
        case .hubNameSet(let payload):
            XCTAssertEqual(payload.hubName, "Studio")
        case .cardAnswered, .cardWithdrawn, .cardReplied, .cardRead, .roleOverrideSet,
            .roleOverrideCleared, .providerKeySaved, .providerKeyRemoved,
            .providerKeyVerified, .projectCreated, .projectUpdated,
            .projectCurvedBindingChanged, .repositoryCreated, .repositoryUpdated,
            .repositoryRemoved, .projectDefaultRepoChanged:
            XCTFail("expected hub_name_set result fixture")
        }

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testCardWithdrawnResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_withdrawn_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .cardWithdrawn(let payload) = response.result else {
            XCTFail("expected card_withdrawn result")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testCardAnsweredResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_answered_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .cardAnswered(let payload) = response.result else {
            XCTFail("expected card_answered result")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.resolutionId, "0190d8f0-0000-7000-8000-000000000103")

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testReplyToCardCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("reply_to_card_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .replyToCard(let payload) = request.command else {
            XCTFail("expected reply_to_card command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.body, "Retrying with the other provider.")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testMarkCardReadCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("mark_card_read_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .markCardRead(let payload) = request.command else {
            XCTFail("expected mark_card_read command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testCardRepliedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_replied_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .cardReplied(let payload) = response.result else {
            XCTFail("expected card_replied result")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000104")

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testCardReadResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_read_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .cardRead(let payload) = response.result else {
            XCTFail("expected card_read result")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testSetRoleOverrideCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("set_role_override_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .setRoleOverride(let payload) = request.command else {
            XCTFail("expected set_role_override command")
            return
        }
        XCTAssertEqual(payload.role, "special_circumstances")
        XCTAssertEqual(payload.provider, "zai")
        XCTAssertEqual(payload.modelId, "glm-5.3-flashx")
        XCTAssertEqual(payload.thinkingLevel, "high")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testClearRoleOverrideCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("clear_role_override_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .clearRoleOverride(let payload) = request.command else {
            XCTFail("expected clear_role_override command")
            return
        }
        XCTAssertEqual(payload.role, "mind")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testRoleOverrideSetResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("role_override_set_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .roleOverrideSet(let payload) = response.result else {
            XCTFail("expected role_override_set result")
            return
        }
        XCTAssertEqual(payload.role, .specialCircumstances)
        XCTAssertEqual(payload.assignment.provider, .zai)
        XCTAssertEqual(payload.assignment.modelId, "glm-5.3-flashx")
        XCTAssertEqual(payload.assignment.thinkingLevel, .high)

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testRoleOverrideClearedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("role_override_cleared_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .roleOverrideCleared(let payload) = response.result else {
            XCTFail("expected role_override_cleared result")
            return
        }
        XCTAssertEqual(payload.role, .mind)

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testHubNameSetEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("hub_name_set_event.json")
        let event = try decodeHubNameSetEvent(fixtureText)

        XCTAssertEqual(event.seq, 1)
        XCTAssertEqual(event.type, "hub_name_set")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertNil(event.refs.projectId)
        XCTAssertNil(event.refs.taskId)
        XCTAssertNil(event.refs.droneId)
        XCTAssertNil(event.refs.cardId)
        XCTAssertNil(event.refs.sessionId)
        XCTAssertEqual(event.payload.hubName, "Studio")

        assertFixtureBytes(try encodeHubNameSetEventJSON(event), equalsFixture: fixtureText)
    }

    func testModelRoleChangedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("model_role_changed_event.json")
        let event = try decodeModelRoleChangedEvent(fixtureText)

        XCTAssertEqual(event.seq, 1)
        XCTAssertEqual(event.type, "model_role_changed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertNil(event.refs.projectId)
        XCTAssertNil(event.refs.taskId)
        XCTAssertNil(event.refs.droneId)
        XCTAssertNil(event.refs.cardId)
        XCTAssertNil(event.refs.sessionId)
        XCTAssertEqual(event.payload.role, .specialCircumstances)
        XCTAssertEqual(event.payload.provider, .zai)
        XCTAssertEqual(event.payload.modelId, "glm-5.3-flashx")
        XCTAssertEqual(event.payload.thinkingLevel, .high)

        assertFixtureBytes(try encodeModelRoleChangedEventJSON(event), equalsFixture: fixtureText)
    }

    func testModelRoleChangedClearedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("model_role_changed_cleared_event.json")
        let event = try decodeModelRoleChangedEvent(fixtureText)

        XCTAssertEqual(event.seq, 2)
        XCTAssertEqual(event.type, "model_role_changed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:51:00.000Z")
        XCTAssertNil(event.refs.projectId)
        XCTAssertNil(event.refs.taskId)
        XCTAssertNil(event.refs.droneId)
        XCTAssertNil(event.refs.cardId)
        XCTAssertNil(event.refs.sessionId)
        XCTAssertEqual(event.payload.role, .mind)
        XCTAssertNil(event.payload.provider)
        XCTAssertNil(event.payload.modelId)
        XCTAssertNil(event.payload.thinkingLevel)

        assertFixtureBytes(try encodeModelRoleChangedEventJSON(event), equalsFixture: fixtureText)
    }

    func testSaveProviderKeyCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("save_provider_key_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .saveProviderKey(let payload) = request.command else {
            XCTFail("expected save_provider_key command")
            return
        }
        XCTAssertEqual(payload.provider, .deepseek)
        XCTAssertEqual(payload.key, "fixture-provider-key-value")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testRemoveProviderKeyCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("remove_provider_key_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .removeProviderKey(let payload) = request.command else {
            XCTFail("expected remove_provider_key command")
            return
        }
        XCTAssertEqual(payload.provider, .zai)

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testVerifyProviderKeyCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("verify_provider_key_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .verifyProviderKey(let payload) = request.command else {
            XCTFail("expected verify_provider_key command")
            return
        }
        XCTAssertEqual(payload.provider, .deepseek)

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testProviderKeySavedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("provider_key_saved_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .providerKeySaved(let payload) = response.result else {
            XCTFail("expected provider_key_saved result")
            return
        }
        XCTAssertEqual(payload.provider, .deepseek)
        XCTAssertTrue(payload.configured)
        XCTAssertEqual(payload.verification, .verified)

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProviderKeyRemovedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("provider_key_removed_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .providerKeyRemoved(let payload) = response.result else {
            XCTFail("expected provider_key_removed result")
            return
        }
        XCTAssertEqual(payload.provider, .zai)
        XCTAssertFalse(payload.configured)
        XCTAssertEqual(payload.verification, .unverified)

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProviderKeyVerifiedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("provider_key_verified_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .providerKeyVerified(let payload) = response.result else {
            XCTFail("expected provider_key_verified result")
            return
        }
        XCTAssertEqual(payload.provider, .zai)
        XCTAssertTrue(payload.configured)
        XCTAssertEqual(payload.verification, .verified)

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProviderStatusChangedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("provider_status_changed_event.json")
        let event = try decodeProviderStatusChangedEvent(fixtureText)

        XCTAssertEqual(event.seq, 3)
        XCTAssertEqual(event.type, "provider_status_changed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:54:00.000Z")
        XCTAssertNil(event.refs.projectId)
        XCTAssertNil(event.refs.taskId)
        XCTAssertNil(event.refs.droneId)
        XCTAssertNil(event.refs.cardId)
        XCTAssertNil(event.refs.sessionId)
        XCTAssertEqual(event.payload.provider, .deepseek)
        XCTAssertTrue(event.payload.configured)
        XCTAssertEqual(event.payload.verification, .verified)

        assertFixtureBytes(try encodeProviderStatusChangedEventJSON(event), equalsFixture: fixtureText)
    }

    func testProviderStatusChangedRemovedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("provider_status_changed_removed_event.json")
        let event = try decodeProviderStatusChangedEvent(fixtureText)

        XCTAssertEqual(event.seq, 4)
        XCTAssertEqual(event.type, "provider_status_changed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:55:00.000Z")
        XCTAssertNil(event.refs.projectId)
        XCTAssertNil(event.refs.taskId)
        XCTAssertNil(event.refs.droneId)
        XCTAssertNil(event.refs.cardId)
        XCTAssertNil(event.refs.sessionId)
        XCTAssertEqual(event.payload.provider, .zai)
        XCTAssertFalse(event.payload.configured)
        XCTAssertEqual(event.payload.verification, .unverified)

        assertFixtureBytes(try encodeProviderStatusChangedEventJSON(event), equalsFixture: fixtureText)
    }

    func testProjectsResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("projects_response.json")
        let response = try decodeProjectsResponse(fixtureText)

        XCTAssertEqual(response.projects.count, 3)

        let personal = try XCTUnwrap(response.projects.first)
        XCTAssertEqual(personal.id, "0190d8f0-0000-7000-8000-000000000001")
        XCTAssertEqual(personal.key, "PERSONAL")
        XCTAssertEqual(personal.name, "Personal")
        XCTAssertEqual(personal.kind, .personal)
        XCTAssertEqual(personal.autonomy, .localMerge)
        XCTAssertNil(personal.defaultRepoId)
        XCTAssertEqual(personal.createdAt, "2026-12-30T09:00:00.000Z")
        XCTAssertEqual(personal.updatedAt, "2026-12-30T09:00:00.000Z")
        XCTAssertNil(personal.curvedBaseUrl)
        XCTAssertNil(personal.curvedProjectKey)

        let acme = response.projects[1]
        XCTAssertEqual(acme.id, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(acme.key, "ACME")
        XCTAssertEqual(acme.name, "Acme Operations")
        XCTAssertEqual(acme.kind, .standard)
        XCTAssertEqual(acme.autonomy, .openPr)

        let beta = response.projects[2]
        XCTAssertEqual(beta.id, "0190d8f0-0000-7000-8000-000000000006")
        XCTAssertEqual(beta.key, "BETA")
        XCTAssertEqual(beta.name, "Beta Program")
        XCTAssertEqual(beta.kind, .standard)
        XCTAssertEqual(beta.autonomy, .localMerge)
        XCTAssertEqual(beta.curvedBaseUrl, "https://tracker.example.com")
        XCTAssertEqual(beta.curvedProjectKey, "TES")

        assertFixtureBytes(try encodeProjectsResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProjectSnapshotFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_snapshot.json")
        let snapshot = try decodeProjectSnapshot(fixtureText)

        XCTAssertEqual(snapshot.id, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(snapshot.key, "ACME")
        XCTAssertEqual(snapshot.name, "Acme Operations")
        XCTAssertEqual(snapshot.kind, .standard)
        XCTAssertEqual(snapshot.autonomy, .openPr)
        XCTAssertNil(snapshot.defaultRepoId)
        XCTAssertEqual(snapshot.createdAt, "2026-12-30T09:00:00.000Z")
        XCTAssertEqual(snapshot.updatedAt, "2026-12-30T09:00:00.000Z")
        XCTAssertNil(snapshot.curvedBaseUrl)
        XCTAssertNil(snapshot.curvedProjectKey)
        XCTAssertEqual(snapshot.repositories?.count, 0)

        assertFixtureBytes(try encodeProjectSnapshotJSON(snapshot), equalsFixture: fixtureText)
    }

    func testCreateProjectCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("create_project_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .createProject(let payload) = request.command else {
            XCTFail("expected create_project command")
            return
        }
        XCTAssertEqual(payload.key, "ACME")
        XCTAssertEqual(payload.name, "Acme Operations")
        XCTAssertEqual(payload.autonomy, "open_pr")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testUpdateProjectCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("update_project_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .updateProject(let payload) = request.command else {
            XCTFail("expected update_project command")
            return
        }
        XCTAssertEqual(payload.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(payload.name, "Acme Refined")
        XCTAssertEqual(payload.autonomy, "ask")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testSetProjectCurvedBindingCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("set_project_curved_binding_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .setProjectCurvedBinding(let payload) = request.command else {
            XCTFail("expected set_project_curved_binding command")
            return
        }
        XCTAssertEqual(payload.projectId, "0190d8f0-0000-7000-8000-000000000006")
        XCTAssertEqual(payload.curvedBaseUrl, "https://tracker.example.com")
        XCTAssertEqual(payload.curvedProjectKey, "TES")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testClearProjectCurvedBindingCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("clear_project_curved_binding_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .clearProjectCurvedBinding(let payload) = request.command else {
            XCTFail("expected clear_project_curved_binding command")
            return
        }
        XCTAssertEqual(payload.projectId, "0190d8f0-0000-7000-8000-000000000006")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testProjectCreatedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_created_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .projectCreated(let project) = response.result else {
            XCTFail("expected project_created result")
            return
        }
        XCTAssertEqual(project.id, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(project.key, "ACME")
        XCTAssertEqual(project.name, "Acme Operations")
        XCTAssertEqual(project.kind, .standard)
        XCTAssertEqual(project.autonomy, .openPr)
        XCTAssertNil(project.defaultRepoId)
        XCTAssertEqual(project.createdAt, "2026-12-30T09:00:00.000Z")
        XCTAssertEqual(project.updatedAt, "2026-12-30T09:00:00.000Z")
        XCTAssertNil(project.curvedBaseUrl)
        XCTAssertNil(project.curvedProjectKey)

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProjectUpdatedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_updated_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .projectUpdated(let project) = response.result else {
            XCTFail("expected project_updated result")
            return
        }
        XCTAssertEqual(project.id, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(project.key, "ACME")
        XCTAssertEqual(project.name, "Acme Refined")
        XCTAssertEqual(project.kind, .standard)
        XCTAssertEqual(project.autonomy, .ask)
        XCTAssertEqual(project.updatedAt, "2026-12-30T09:05:00.000Z")

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProjectCurvedBindingChangedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_curved_binding_changed_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .projectCurvedBindingChanged(let project) = response.result else {
            XCTFail("expected project_curved_binding_changed result")
            return
        }
        XCTAssertEqual(project.id, "0190d8f0-0000-7000-8000-000000000006")
        XCTAssertEqual(project.key, "BETA")
        XCTAssertEqual(project.name, "Beta Program")
        XCTAssertEqual(project.kind, .standard)
        XCTAssertEqual(project.autonomy, .localMerge)
        XCTAssertEqual(project.curvedBaseUrl, "https://tracker.example.com")
        XCTAssertEqual(project.curvedProjectKey, "TES")
        XCTAssertEqual(project.updatedAt, "2026-12-30T09:10:00.000Z")

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProjectCreatedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_created_event.json")
        let event = try decodeProjectCreatedEvent(fixtureText)

        XCTAssertEqual(event.seq, 7)
        XCTAssertEqual(event.type, "project_created")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-30T09:00:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertNil(event.refs.taskId)
        XCTAssertNil(event.refs.droneId)
        XCTAssertNil(event.refs.cardId)
        XCTAssertNil(event.refs.sessionId)
        XCTAssertEqual(event.payload.key, "ACME")
        XCTAssertEqual(event.payload.name, "Acme Operations")
        XCTAssertEqual(event.payload.kind, .standard)
        XCTAssertEqual(event.payload.autonomy, .openPr)

        assertFixtureBytes(try encodeProjectCreatedEventJSON(event), equalsFixture: fixtureText)
    }

    func testProjectUpdatedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_updated_event.json")
        let event = try decodeProjectUpdatedEvent(fixtureText)

        XCTAssertEqual(event.seq, 8)
        XCTAssertEqual(event.type, "project_updated")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-30T09:05:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.payload.key, "ACME")
        XCTAssertEqual(event.payload.name, "Acme Refined")
        XCTAssertEqual(event.payload.autonomy, .ask)

        assertFixtureBytes(try encodeProjectUpdatedEventJSON(event), equalsFixture: fixtureText)
    }

    func testProjectCurvedBindingChangedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_curved_binding_changed_event.json")
        let event = try decodeProjectCurvedBindingChangedEvent(fixtureText)

        XCTAssertEqual(event.seq, 9)
        XCTAssertEqual(event.type, "project_curved_binding_changed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-30T09:10:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000006")
        XCTAssertEqual(event.payload.key, "BETA")
        XCTAssertEqual(event.payload.curvedBaseUrl, "https://tracker.example.com")
        XCTAssertEqual(event.payload.curvedProjectKey, "TES")

        assertFixtureBytes(
            try encodeProjectCurvedBindingChangedEventJSON(event),
            equalsFixture: fixtureText
        )
    }

    func testProjectCurvedBindingClearedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_curved_binding_cleared_event.json")
        let event = try decodeProjectCurvedBindingChangedEvent(fixtureText)

        XCTAssertEqual(event.seq, 10)
        XCTAssertEqual(event.type, "project_curved_binding_changed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-30T09:15:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000006")
        XCTAssertEqual(event.payload.key, "BETA")
        XCTAssertNil(event.payload.curvedBaseUrl)
        XCTAssertNil(event.payload.curvedProjectKey)

        let encoded = try encodeProjectCurvedBindingChangedEventJSON(event)
        XCTAssertFalse(encoded.contains("curvedBaseUrl"))
        XCTAssertFalse(encoded.contains("curvedProjectKey"))
        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testPersonalProjectLockedErrorFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error_personal_project_locked.json")
        let envelope = try decodeErrorEnvelope(fixtureText)

        XCTAssertEqual(envelope.error.code, .personalProjectLocked)
        XCTAssertEqual(envelope.error.code.rawValue, "personal_project_locked")
        XCTAssertEqual(envelope.error.message, "personal project is locked")
        XCTAssertNil(envelope.error.requestId)
        XCTAssertFalse(envelope.error.retryable)
        XCTAssertEqual(envelope.error.details?.field, "autonomy")
        XCTAssertNil(envelope.error.details?.repoId)
        XCTAssertNil(envelope.error.details?.branch)
        XCTAssertNil(envelope.error.details?.path)
        XCTAssertNil(envelope.error.details?.verification)

        assertFixtureBytes(try encodeErrorEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testPersonalProjectLockedCurvedBindingErrorFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error_personal_project_locked_curved_binding.json")
        let envelope = try decodeErrorEnvelope(fixtureText)

        XCTAssertEqual(envelope.error.code, .personalProjectLocked)
        XCTAssertEqual(envelope.error.code.rawValue, "personal_project_locked")
        XCTAssertEqual(envelope.error.message, "personal project is locked")
        XCTAssertNil(envelope.error.requestId)
        XCTAssertFalse(envelope.error.retryable)
        XCTAssertEqual(envelope.error.details?.field, "curvedBinding")
        XCTAssertNil(envelope.error.details?.repoId)
        XCTAssertNil(envelope.error.details?.branch)
        XCTAssertNil(envelope.error.details?.path)
        XCTAssertNil(envelope.error.details?.verification)

        assertFixtureBytes(try encodeErrorEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testSessionRenewedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_renewed_event.json")
        let event = try decodeSessionRenewedEvent(fixtureText)

        XCTAssertEqual(event.seq, 6)
        XCTAssertEqual(event.type, "session_renewed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:53:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.droneId, "0190d8f0-0000-7000-8000-000000000005")
        XCTAssertNil(event.refs.cardId)
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000802")
        XCTAssertEqual(event.payload.previousSessionId, "0190d8f0-0000-7000-8000-000000000801")
        XCTAssertEqual(event.payload.sessionId, "0190d8f0-0000-7000-8000-000000000802")
        XCTAssertEqual(event.payload.reason.rawValue, "file_missing")

        assertFixtureBytes(try encodeSessionRenewedEventJSON(event), equalsFixture: fixtureText)
    }

    func testSessionRenewedResumeFailureEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_renewed_resume_failure_event.json")
        let event = try decodeSessionRenewedEvent(fixtureText)

        XCTAssertEqual(event.seq, 7)
        XCTAssertEqual(event.type, "session_renewed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:54:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.droneId, "0190d8f0-0000-7000-8000-000000000005")
        XCTAssertNil(event.refs.cardId)
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000802")
        XCTAssertEqual(event.payload.previousSessionId, "0190d8f0-0000-7000-8000-000000000801")
        XCTAssertEqual(event.payload.sessionId, "0190d8f0-0000-7000-8000-000000000802")
        XCTAssertEqual(event.payload.reason.rawValue, "file_corrupt")
        XCTAssertEqual(event.payload.resumeFailure?.rawValue, "reported_file_mismatch")

        assertFixtureBytes(try encodeSessionRenewedEventJSON(event), equalsFixture: fixtureText)
    }

    func testSessionRenewedContextOverflowEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_renewed_context_overflow_event.json")
        let event = try decodeSessionRenewedEvent(fixtureText)

        XCTAssertEqual(event.seq, 8)
        XCTAssertEqual(event.type, "session_renewed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:56:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.droneId, "0190d8f0-0000-7000-8000-000000000005")
        XCTAssertNil(event.refs.cardId)
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000802")
        XCTAssertEqual(event.payload.previousSessionId, "0190d8f0-0000-7000-8000-000000000801")
        XCTAssertEqual(event.payload.sessionId, "0190d8f0-0000-7000-8000-000000000802")
        XCTAssertEqual(event.payload.reason.rawValue, "context_overflow")
        XCTAssertNil(event.payload.resumeFailure)

        assertFixtureBytes(try encodeSessionRenewedEventJSON(event), equalsFixture: fixtureText)
    }

    func testSessionRenewedWireValuesMatchDocumentedValues() throws {
        XCTAssertEqual(SessionKind.mind.rawValue, "mind")
        XCTAssertEqual(SessionKind.drone.rawValue, "drone")
        XCTAssertEqual(
            try encodeSessionKindJSON(.mind),
            "\"mind\"\n"
        )
        let reasons: [(SessionRenewedReason, String)] = [
            (.promptChanged, "prompt_changed"),
            (.toolsChanged, "tools_changed"),
            (.worktreeChanged, "worktree_changed"),
            (.fileMissing, "file_missing"),
            (.fileCorrupt, "file_corrupt"),
            (.contextOverflow, "context_overflow"),
        ]
        for (reason, wire) in reasons {
            XCTAssertEqual(reason.rawValue, wire)
            XCTAssertEqual(try encodeSessionRenewedReasonJSON(reason), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeSessionRenewedReason("\"\(wire)\""), reason)
        }
        XCTAssertNil(SessionRenewedReason(rawValue: "future_reason"))

        let failures: [(SessionRenewedResumeFailure, String)] = [
            (.reportedFileMismatch, "reported_file_mismatch"),
            (.reportedFileInvalid, "reported_file_invalid"),
            (.reportedFileSymlink, "reported_file_symlink"),
            (.storedFileRefInvalid, "stored_file_ref_invalid"),
            (.providerKeyMissing, "provider_key_missing"),
            (.keychainUnavailable, "keychain_unavailable"),
            (.keychainFailure, "keychain_failure"),
            (.launchConfigInvalid, "launch_config_invalid"),
            (.launchEnvironmentInvalid, "launch_environment_invalid"),
            (.launchHookFailed, "launch_hook_failed"),
            (.launchArgumentsRejected, "launch_arguments_rejected"),
            (.launchIoFailed, "launch_io_failed"),
            (.resumeStampInvalid, "resume_stamp_invalid"),
            (.rpcFraming, "rpc_framing"),
            (.rpcQueueOverflow, "rpc_queue_overflow"),
            (.rpcCommandTimeout, "rpc_command_timeout"),
            (.rpcProcessExited, "rpc_process_exited"),
            (.rpcIo, "rpc_io"),
            (.rpcDisposed, "rpc_disposed"),
            (.rpcCapabilityMismatch, "rpc_capability_mismatch"),
            (.rpcProtocol, "rpc_protocol"),
            (.rpcHandshakeTimeout, "rpc_handshake_timeout"),
        ]
        for (failure, wire) in failures {
            XCTAssertEqual(failure.rawValue, wire)
            XCTAssertEqual(
                try encodeSessionRenewedResumeFailureJSON(failure),
                "\"\(wire)\"\n"
            )
            XCTAssertEqual(
                try decodeSessionRenewedResumeFailure("\"\(wire)\""),
                failure
            )
        }
        XCTAssertNil(SessionRenewedResumeFailure(rawValue: "future_failure"))
    }

    func testCardResolutionReplyFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_resolution_reply.json")
        let resolution = try decodeCardResolution(fixtureText)

        XCTAssertEqual(resolution.resolutionId, "0190d8f0-0000-7000-8000-000000000103")
        XCTAssertEqual(resolution.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(resolution.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(resolution.actionId, "action_wait")
        XCTAssertEqual(resolution.answers.count, 1)
        XCTAssertEqual(resolution.answers[0].name, "q1")
        XCTAssertEqual(resolution.answers[0].value, "Yes")
        if case .replyChoice = resolution.result {
        } else {
            XCTFail("expected reply_choice result")
        }
        XCTAssertEqual(resolution.createdAt, "2026-12-16T16:50:20.617Z")

        assertFixtureBytes(try encodeCardResolutionJSON(resolution), equalsFixture: fixtureText)
    }

    func testCardResolutionEffectSucceededFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_resolution_effect_succeeded.json")
        let resolution = try decodeCardResolution(fixtureText)

        XCTAssertEqual(resolution.actionId, "action_retry")
        XCTAssertTrue(resolution.answers.isEmpty)
        guard case .effectSucceeded(let payload) = resolution.result else {
            XCTFail("expected effect_succeeded result")
            return
        }
        if case .retryTurn(let effect) = payload.effect {
            XCTAssertEqual(effect.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
        } else {
            XCTFail("expected retry_turn effect")
        }

        assertFixtureBytes(try encodeCardResolutionJSON(resolution), equalsFixture: fixtureText)
    }

    func testCardResolutionEffectFailedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_resolution_effect_failed.json")
        let resolution = try decodeCardResolution(fixtureText)

        XCTAssertEqual(resolution.actionId, "action_retry")
        XCTAssertTrue(resolution.answers.isEmpty)
        guard case .effectFailed(let payload) = resolution.result else {
            XCTFail("expected effect_failed result")
            return
        }
        if case .useOtherProvider(let effect) = payload.effect {
            XCTAssertEqual(effect.targetRole, .drone)
            XCTAssertEqual(effect.provider, .zai)
            XCTAssertEqual(effect.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
        } else {
            XCTFail("expected use_other_provider effect")
        }
        XCTAssertEqual(payload.message, "provider is not configured")

        assertFixtureBytes(try encodeCardResolutionJSON(resolution), equalsFixture: fixtureText)
    }

    func testCardAnsweredEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_answered_event.json")
        let event = try decodeCardAnsweredEvent(fixtureText)

        XCTAssertEqual(event.seq, 2)
        XCTAssertEqual(event.type, "card_answered")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000002")
        XCTAssertNil(event.refs.droneId)
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(event.payload.actionId, "action_wait")
        XCTAssertEqual(event.payload.resolutionId, "0190d8f0-0000-7000-8000-000000000103")
        XCTAssertEqual(event.payload.status.rawValue, "answered")

        assertFixtureBytes(try encodeCardAnsweredEventJSON(event), equalsFixture: fixtureText)
    }

    func testCardRevisedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_revised_event.json")
        let event = try decodeCardRevisedEvent(fixtureText)

        XCTAssertEqual(event.seq, 2)
        XCTAssertEqual(event.type, "card_revised")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000002")
        XCTAssertNil(event.refs.droneId)
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "open")

        assertFixtureBytes(try encodeCardRevisedEventJSON(event), equalsFixture: fixtureText)
    }

    func testCardWithdrawnEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_withdrawn_event.json")
        let event = try decodeCardWithdrawnEvent(fixtureText)

        XCTAssertEqual(event.seq, 3)
        XCTAssertEqual(event.type, "card_withdrawn")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000002")
        XCTAssertNil(event.refs.droneId)
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "withdrawn")

        assertFixtureBytes(try encodeCardWithdrawnEventJSON(event), equalsFixture: fixtureText)
    }

    func testCardRepliedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_replied_event.json")
        let event = try decodeCardRepliedEvent(fixtureText)

        XCTAssertEqual(event.seq, 4)
        XCTAssertEqual(event.type, "card_replied")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:51:00.000Z")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.messageId, "0190d8f0-0000-7000-8000-000000000104")
        XCTAssertEqual(event.payload.status.rawValue, "open")

        let encoded = try encodeCardRepliedEventJSON(event)
        XCTAssertFalse(encoded.contains("\"body\""))
        XCTAssertFalse(encoded.contains("\"evidence\""))
        XCTAssertFalse(encoded.contains("\"thread\""))
        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testCardReadEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_read_event.json")
        let event = try decodeCardReadEvent(fixtureText)

        XCTAssertEqual(event.seq, 5)
        XCTAssertEqual(event.type, "card_read")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:52:00.000Z")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.status.rawValue, "open")

        let encoded = try encodeCardReadEventJSON(event)
        XCTAssertFalse(encoded.contains("\"body\""))
        XCTAssertFalse(encoded.contains("\"evidence\""))
        XCTAssertFalse(encoded.contains("\"thread\""))
        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testWakeCardAnsweredFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("wake_card_answered.json")
        let wake = try decodeWake(fixtureText)

        XCTAssertEqual(wake.id, "0190d8f0-0000-7000-8000-000000000201")
        XCTAssertEqual(wake.recipient.rawValue, "mind")
        XCTAssertEqual(wake.kind.rawValue, "card_answered")
        XCTAssertEqual(wake.status.rawValue, "pending")
        XCTAssertNil(wake.batchId)
        XCTAssertEqual(wake.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertNil(wake.deliveredAt)
        XCTAssertNil(wake.acknowledgedAt)
        XCTAssertEqual(wake.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        guard case .cardAnswered(let payload) = wake.payload else {
            XCTFail("expected card_answered wake payload")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(payload.actionId, "action_wait")
        XCTAssertEqual(payload.resolutionId, "0190d8f0-0000-7000-8000-000000000103")
        XCTAssertEqual(payload.answers.count, 1)
        XCTAssertEqual(payload.answers[0].name, "q1")
        XCTAssertEqual(payload.answers[0].value, "Yes")
        if case .replyChoice = payload.result {
        } else {
            XCTFail("expected reply_choice result")
        }

        assertFixtureBytes(try encodeWakeJSON(wake), equalsFixture: fixtureText)
    }

    func testWakeCardRepliedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("wake_card_replied.json")
        let wake = try decodeWake(fixtureText)

        XCTAssertEqual(wake.id, "0190d8f0-0000-7000-8000-000000000202")
        XCTAssertEqual(wake.recipient.rawValue, "mind")
        XCTAssertEqual(wake.kind.rawValue, "card_replied")
        XCTAssertEqual(wake.status.rawValue, "pending")
        XCTAssertNil(wake.batchId)
        XCTAssertEqual(wake.createdAt, "2026-12-16T16:51:00.000Z")
        XCTAssertNil(wake.deliveredAt)
        XCTAssertNil(wake.acknowledgedAt)
        XCTAssertEqual(wake.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        guard case .cardReplied(let payload) = wake.payload else {
            XCTFail("expected card_replied wake payload")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000104")
        XCTAssertEqual(payload.author.rawValue, "host")

        let encoded = try encodeWakeJSON(wake)
        XCTAssertFalse(encoded.contains("\"body\""))
        XCTAssertFalse(encoded.contains("\"evidence\""))
        XCTAssertFalse(encoded.contains("\"thread\""))
        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testWsHelloFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("ws_hello.json")
        let frame = try decodeHelloFrame(fixtureText)

        XCTAssertEqual(frame.kind.rawValue, "hello")
        XCTAssertEqual(frame.afterSeq, 1234)
        XCTAssertEqual(frame.protocolVersion, "1.0.0")
        XCTAssertEqual(frame.recordId, "0190d8f0-0000-7000-8000-000000000000")

        assertFixtureBytes(try encodeHelloFrameJSON(frame), equalsFixture: fixtureText)
    }

    func testWsWelcomeFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("ws_welcome.json")
        let frame = try decodeWelcomeFrame(fixtureText)

        XCTAssertEqual(frame.kind.rawValue, "welcome")
        XCTAssertEqual(frame.protocolVersion, "1.0.0")
        XCTAssertEqual(frame.recordId, "0190d8f0-0000-7000-8000-000000000000")
        XCTAssertEqual(frame.seq, 1234)

        assertFixtureBytes(try encodeWelcomeFrameJSON(frame), equalsFixture: fixtureText)
    }

    func testWsEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("ws_event.json")
        let frame = try decodeEventFrame(fixtureText)

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 1235)
        XCTAssertEqual(frame.event.type, "example_event")
        XCTAssertEqual(frame.event.actor.kind.rawValue, "host")
        XCTAssertEqual(frame.event.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertEqual(
            frame.event.refs.projectId,
            "0190d8f0-0000-7000-8000-000000000003"
        )
        XCTAssertEqual(
            frame.event.refs.taskId,
            "0190d8f0-0000-7000-8000-000000000004"
        )
        XCTAssertEqual(
            frame.event.refs.droneId,
            "0190d8f0-0000-7000-8000-000000000005"
        )
        XCTAssertEqual(
            frame.event.refs.cardId,
            "0190d8f0-0000-7000-8000-000000000006"
        )
        XCTAssertEqual(
            frame.event.refs.sessionId,
            "0190d8f0-0000-7000-8000-000000000002"
        )

        assertFixtureBytes(try encodeEventFrameJSON(frame), equalsFixture: fixtureText)
    }

    func testWsErrorFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("ws_error.json")
        let frame = try decodeErrorFrame(fixtureText)

        XCTAssertEqual(frame.kind.rawValue, "error")
        XCTAssertEqual(frame.error.code.rawValue, "protocol_incompatible")
        XCTAssertEqual(frame.error.message, "protocol version incompatible")
        XCTAssertEqual(
            frame.error.requestId,
            "0190d8f0-0000-7000-8000-000000000000"
        )
        XCTAssertFalse(frame.error.retryable)

        assertFixtureBytes(try encodeErrorFrameJSON(frame), equalsFixture: fixtureText)
    }

    func testWsResyncRequiredFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("ws_resync_required.json")
        let frame = try decodeResyncRequiredFrame(fixtureText)

        XCTAssertEqual(frame.kind.rawValue, "resync_required")
        XCTAssertEqual(frame.reason.rawValue, "record_mismatch")

        assertFixtureBytes(
            try encodeResyncRequiredFrameJSON(frame),
            equalsFixture: fixtureText
        )
    }

    func testWsSubscribeStreamFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("ws_subscribe_stream.json")
        let frame = try decodeSubscribeStreamFrame(fixtureText)

        XCTAssertEqual(frame.kind.rawValue, "subscribe_stream")
        XCTAssertEqual(frame.streamId, "0190d8f0-0000-7000-8000-000000000001")
        XCTAssertEqual(frame.topic.kind.rawValue, "session")
        XCTAssertEqual(
            frame.topic.sessionId,
            "0190d8f0-0000-7000-8000-000000000002"
        )

        assertFixtureBytes(
            try encodeSubscribeStreamFrameJSON(frame),
            equalsFixture: fixtureText
        )
    }

    func testWsUnsubscribeStreamFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("ws_unsubscribe_stream.json")
        let frame = try decodeUnsubscribeStreamFrame(fixtureText)

        XCTAssertEqual(frame.kind.rawValue, "unsubscribe_stream")
        XCTAssertEqual(frame.streamId, "0190d8f0-0000-7000-8000-000000000001")

        assertFixtureBytes(
            try encodeUnsubscribeStreamFrameJSON(frame),
            equalsFixture: fixtureText
        )
    }

    func testWsStreamFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("ws_stream.json")
        let frame = try decodeStreamFrame(fixtureText)

        XCTAssertEqual(frame.kind.rawValue, "stream")
        XCTAssertEqual(frame.streamId, "0190d8f0-0000-7000-8000-000000000001")
        XCTAssertEqual(frame.streamSeq, 1)

        assertFixtureBytes(try encodeStreamFrameJSON(frame), equalsFixture: fixtureText)
    }

    func testMetaUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "meta.json",
            decode: { try decodeMetaResponse($0) },
            encode: { try encodeMetaResponseJSON($0) }
        ) { root in
            root["futureMetaField"] = ["nested": true]
        }
    }

    func testSnapshotUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "snapshot.json",
            decode: { try decodeSnapshot($0) },
            encode: { try encodeSnapshotJSON($0) }
        ) { root in
            root["futureSnapshotField"] = 1
            var settings = try XCTUnwrap(root["settings"] as? [String: Any])
            settings["futureSetting"] = "ignored"
            root["settings"] = settings
        }

        // Real ProjectSnapshot entries keep their full wire shape while
        // unknown fields inside the entry are ignored.
        let projectFixture = try loadFixture("project_snapshot.json")
        var projectEntry = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(projectFixture.utf8)) as? [String: Any]
        )
        projectEntry["futureProjectField"] = true
        let mutatedProjectText = try XCTUnwrap(
            String(
                data: try JSONSerialization.data(
                    withJSONObject: projectEntry,
                    options: [.sortedKeys]
                ),
                encoding: .utf8
            )
        )

        let mutatedEntry = try decodeProjectSnapshot(mutatedProjectText)
        XCTAssertEqual(mutatedEntry.key, "ACME")
        let encodedEntry = try encodeProjectSnapshotJSON(mutatedEntry)
        XCTAssertFalse(encodedEntry.contains("futureProjectField"))
        assertFixtureBytes(encodedEntry, equalsFixture: projectFixture)

        // The snapshot envelope carries the same real projection.
        let expectedEntry = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(projectFixture.utf8)) as? [String: Any]
        )
        let withProjects = try mutateFixture("snapshot.json") { root in
            var projects = try XCTUnwrap(root["projects"] as? [[String: Any]])
            projects.append(expectedEntry)
            root["projects"] = projects
        }
        let snapshotWithProjects = try decodeSnapshot(withProjects)
        XCTAssertEqual(snapshotWithProjects.projects.count, 1)
        let encodedSnapshot = try encodeSnapshotJSON(snapshotWithProjects)
        let encodedObject = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(encodedSnapshot.utf8)) as? [String: Any]
        )
        let encodedProjects = try XCTUnwrap(encodedObject["projects"] as? [[String: Any]])
        XCTAssertEqual(encodedProjects.count, 1)
        let encodedProjectsData = try JSONSerialization.data(
            withJSONObject: encodedProjects,
            options: [.sortedKeys]
        )
        let expectedProjectsData = try JSONSerialization.data(
            withJSONObject: [expectedEntry],
            options: [.sortedKeys]
        )
        XCTAssertEqual(encodedProjectsData, expectedProjectsData)
    }

    func testEventsUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "events.json",
            decode: { try decodeEventsResponse($0) },
            encode: { try encodeEventsResponseJSON($0) }
        ) { root in
            root["futureEnvelopeField"] = "ignored"
            var events = try XCTUnwrap(root["events"] as? [[String: Any]])
            var event = try XCTUnwrap(events.first)
            event["futureEventField"] = true

            var actor = try XCTUnwrap(event["actor"] as? [String: Any])
            actor["futureActorField"] = 123
            event["actor"] = actor

            var refs = try XCTUnwrap(event["refs"] as? [String: Any])
            refs["futureRefId"] = "0190d8f0-0000-7000-8000-000000000099"
            event["refs"] = refs

            var payload = try XCTUnwrap(event["payload"] as? [String: Any])
            payload["futurePayloadField"] = ["ignored": true]
            event["payload"] = payload

            events[0] = event
            root["events"] = events
        }
    }

    func testHubNameSetEventUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "hub_name_set_event.json",
            decode: { try decodeHubNameSetEvent($0) },
            encode: { try encodeHubNameSetEventJSON($0) }
        ) { root in
            root["futureEventField"] = true

            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = "ignored"
            root["payload"] = payload

            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "0190d8f0-0000-7000-8000-000000000099"
            root["refs"] = refs
        }
    }

    func testRoleOverrideCommandAndResponseUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "set_role_override_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            command["futureCommandField"] = "ignored"
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 1
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "clear_role_override_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 1
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "role_override_set_response.json",
            decode: { try decodeCommandResponse($0) },
            encode: { try encodeCommandResponseJSON($0) }
        ) { root in
            root["futureResponseField"] = true
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            result["futureResultField"] = true
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = true
            var assignment = try XCTUnwrap(content["assignment"] as? [String: Any])
            assignment["futureAssignmentField"] = true
            content["assignment"] = assignment
            result["content"] = content
            root["result"] = result
        }

        try assertUnknownFieldsIgnored(
            fixture: "role_override_cleared_response.json",
            decode: { try decodeCommandResponse($0) },
            encode: { try encodeCommandResponseJSON($0) }
        ) { root in
            root["futureResponseField"] = true
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            result["futureResultField"] = true
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = true
            result["content"] = content
            root["result"] = result
        }
    }

    func testModelRoleChangedEventUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "model_role_changed_event.json",
            decode: { try decodeModelRoleChangedEvent($0) },
            encode: { try encodeModelRoleChangedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = true
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "model_role_changed_cleared_event.json",
            decode: { try decodeModelRoleChangedEvent($0) },
            encode: { try encodeModelRoleChangedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }
    }

    func testProviderKeyCommandResponseAndEventUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "save_provider_key_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            command["futureCommandField"] = "ignored"
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 1
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "remove_provider_key_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 1
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "verify_provider_key_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 1
            command["content"] = content
            root["command"] = command
        }

        for fixture in [
            "provider_key_saved_response.json",
            "provider_key_removed_response.json",
            "provider_key_verified_response.json",
        ] {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeCommandResponse($0) },
                encode: { try encodeCommandResponseJSON($0) }
            ) { root in
                root["futureResponseField"] = true
                var result = try XCTUnwrap(root["result"] as? [String: Any])
                result["futureResultField"] = true
                var content = try XCTUnwrap(result["content"] as? [String: Any])
                content["futureContentField"] = true
                result["content"] = content
                root["result"] = result
            }
        }

        for fixture in [
            "provider_status_changed_event.json",
            "provider_status_changed_removed_event.json",
        ] {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeProviderStatusChangedEvent($0) },
                encode: { try encodeProviderStatusChangedEventJSON($0) }
            ) { root in
                root["futureEventField"] = true
                var actor = try XCTUnwrap(root["actor"] as? [String: Any])
                actor["futureActorField"] = true
                root["actor"] = actor
                var refs = try XCTUnwrap(root["refs"] as? [String: Any])
                refs["futureRefId"] = "ignored"
                root["refs"] = refs
                var payload = try XCTUnwrap(root["payload"] as? [String: Any])
                payload["futurePayloadField"] = true
                root["payload"] = payload
            }
        }
    }

    func testProjectCommandFixturesIgnoreUnknownFields() throws {
        for fixture in [
            "create_project_command.json",
            "update_project_command.json",
            "set_project_curved_binding_command.json",
            "clear_project_curved_binding_command.json",
        ] {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeCommandRequest($0) },
                encode: { try encodeCommandRequestJSON($0) }
            ) { root in
                root["futureRequestField"] = true
                var command = try XCTUnwrap(root["command"] as? [String: Any])
                command["futureCommandField"] = "ignored"
                var content = try XCTUnwrap(command["content"] as? [String: Any])
                content["futureContentField"] = 1
                command["content"] = content
                root["command"] = command
            }
        }
    }

    func testProjectResponseFixturesIgnoreUnknownFields() throws {
        for fixture in [
            "project_created_response.json",
            "project_updated_response.json",
            "project_curved_binding_changed_response.json",
        ] {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeCommandResponse($0) },
                encode: { try encodeCommandResponseJSON($0) }
            ) { root in
                root["futureResponseField"] = true
                var result = try XCTUnwrap(root["result"] as? [String: Any])
                result["futureResultField"] = true
                var content = try XCTUnwrap(result["content"] as? [String: Any])
                content["futureContentField"] = true
                result["content"] = content
                root["result"] = result
            }
        }
    }

    func testProjectEventFixturesIgnoreUnknownFields() throws {
        try assertUnknownFieldsIgnored(
            fixture: "project_created_event.json",
            decode: { try decodeProjectCreatedEvent($0) },
            encode: { try encodeProjectCreatedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = true
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "project_updated_event.json",
            decode: { try decodeProjectUpdatedEvent($0) },
            encode: { try encodeProjectUpdatedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        for fixture in [
            "project_curved_binding_changed_event.json",
            "project_curved_binding_cleared_event.json",
        ] {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeProjectCurvedBindingChangedEvent($0) },
                encode: { try encodeProjectCurvedBindingChangedEventJSON($0) }
            ) { root in
                root["futureEventField"] = true
                var payload = try XCTUnwrap(root["payload"] as? [String: Any])
                payload["futurePayloadField"] = true
                root["payload"] = payload
            }
        }
    }

    func testProjectSnapshotAndListFixturesIgnoreUnknownFields() throws {
        try assertUnknownFieldsIgnored(
            fixture: "project_snapshot.json",
            decode: { try decodeProjectSnapshot($0) },
            encode: { try encodeProjectSnapshotJSON($0) }
        ) { root in
            root["futureProjectField"] = true
        }

        try assertUnknownFieldsIgnored(
            fixture: "projects_response.json",
            decode: { try decodeProjectsResponse($0) },
            encode: { try encodeProjectsResponseJSON($0) }
        ) { root in
            root["futureEnvelopeField"] = true
            var projects = try XCTUnwrap(root["projects"] as? [[String: Any]])
            var project = try XCTUnwrap(projects.first)
            project["futureProjectField"] = true
            projects[0] = project
            root["projects"] = projects
        }
    }

    func testPersonalProjectLockedErrorIgnoresUnknownFields() throws {
        try assertUnknownFieldsIgnored(
            fixture: "error_personal_project_locked.json",
            decode: { try decodeErrorEnvelope($0) },
            encode: { try encodeErrorEnvelopeJSON($0) }
        ) { root in
            root["futureEnvelopeField"] = true
            var error = try XCTUnwrap(root["error"] as? [String: Any])
            error["futureErrorField"] = true
            var details = try XCTUnwrap(error["details"] as? [String: Any])
            details["futureDetailField"] = true
            error["details"] = details
            root["error"] = error
        }
    }

    func testPersonalProjectLockedCurvedBindingErrorIgnoresUnknownFields() throws {
        try assertUnknownFieldsIgnored(
            fixture: "error_personal_project_locked_curved_binding.json",
            decode: { try decodeErrorEnvelope($0) },
            encode: { try encodeErrorEnvelopeJSON($0) }
        ) { root in
            root["futureEnvelopeField"] = true
            var error = try XCTUnwrap(root["error"] as? [String: Any])
            error["futureErrorField"] = true
            var details = try XCTUnwrap(error["details"] as? [String: Any])
            details["futureDetailField"] = true
            error["details"] = details
            root["error"] = error
        }
    }

    func testSessionRenewedEventUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "session_renewed_event.json",
            decode: { try decodeSessionRenewedEvent($0) },
            encode: { try encodeSessionRenewedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true

            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = 123
            root["actor"] = actor

            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = "ignored"
            payload["prompt"] = "must not be required"
            root["payload"] = payload

            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "0190d8f0-0000-7000-8000-000000000099"
            root["refs"] = refs
        }
    }

    func testSessionRenewedResumeFailureEventUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "session_renewed_resume_failure_event.json",
            decode: { try decodeSessionRenewedEvent($0) },
            encode: { try encodeSessionRenewedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true

            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = "ignored"
            root["payload"] = payload
        }
    }

    func testErrorUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "error.json",
            decode: { try decodeErrorEnvelope($0) },
            encode: { try encodeErrorEnvelopeJSON($0) }
        ) { root in
            root["futureEnvelopeField"] = "ignored"
            var error = try XCTUnwrap(root["error"] as? [String: Any])
            error["futureErrorField"] = true
            root["error"] = error
        }
    }

    func testCommandUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            command["futureCommandField"] = "ignored"
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 42
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "command_response.json",
            decode: { try decodeCommandResponse($0) },
            encode: { try encodeCommandResponseJSON($0) }
        ) { root in
            root["futureResponseField"] = true
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            result["futureResultField"] = "ignored"
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = 42
            result["content"] = content
            root["result"] = result
        }
    }

    func testCardAnswerUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "answer_card_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            command["futureCommandField"] = "ignored"
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 42
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "answer_card_command_answers.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            var answers = try XCTUnwrap(content["answers"] as? [[String: Any]])
            var answer = try XCTUnwrap(answers.first)
            answer["futureAnswerField"] = true
            answers[0] = answer
            content["answers"] = answers
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_answered_response.json",
            decode: { try decodeCommandResponse($0) },
            encode: { try encodeCommandResponseJSON($0) }
        ) { root in
            root["futureResponseField"] = true
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            result["futureResultField"] = "ignored"
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = 42
            result["content"] = content
            root["result"] = result
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_resolution_reply.json",
            decode: { try decodeCardResolution($0) },
            encode: { try encodeCardResolutionJSON($0) }
        ) { root in
            root["futureResolutionField"] = true
            var answers = try XCTUnwrap(root["answers"] as? [[String: Any]])
            var answer = try XCTUnwrap(answers.first)
            answer["futureAnswerField"] = true
            answers[0] = answer
            root["answers"] = answers
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            result["futureResultField"] = true
            root["result"] = result
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_resolution_effect_succeeded.json",
            decode: { try decodeCardResolution($0) },
            encode: { try encodeCardResolutionJSON($0) }
        ) { root in
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            result["futureResultField"] = true
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = true
            var effect = try XCTUnwrap(content["effect"] as? [String: Any])
            effect["futureEffectField"] = "ignored"
            var effectContent = try XCTUnwrap(effect["content"] as? [String: Any])
            effectContent["futureEffectContentField"] = "ignored"
            effect["content"] = effectContent
            content["effect"] = effect
            result["content"] = content
            root["result"] = result
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_resolution_effect_failed.json",
            decode: { try decodeCardResolution($0) },
            encode: { try encodeCardResolutionJSON($0) }
        ) { root in
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = true
            var effect = try XCTUnwrap(content["effect"] as? [String: Any])
            effect["futureEffectField"] = "ignored"
            var effectContent = try XCTUnwrap(effect["content"] as? [String: Any])
            effectContent["futureEffectContentField"] = "ignored"
            effect["content"] = effectContent
            content["effect"] = effect
            result["content"] = content
            root["result"] = result
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_answered_event.json",
            decode: { try decodeCardAnsweredEvent($0) },
            encode: { try encodeCardAnsweredEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = "ignored"
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "wake_card_answered.json",
            decode: { try decodeWake($0) },
            encode: { try encodeWakeJSON($0) }
        ) { root in
            root["futureWakeField"] = true
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = "ignored"
            var content = try XCTUnwrap(payload["content"] as? [String: Any])
            content["futureContentField"] = 42
            var answers = try XCTUnwrap(content["answers"] as? [[String: Any]])
            var answer = try XCTUnwrap(answers.first)
            answer["futureAnswerField"] = true
            answers[0] = answer
            content["answers"] = answers
            var result = try XCTUnwrap(content["result"] as? [String: Any])
            result["futureResultField"] = true
            content["result"] = result
            payload["content"] = content
            root["payload"] = payload
        }
    }

    func testCardWithdrawalAndRevisionUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "withdraw_card_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            command["futureCommandField"] = "ignored"
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 42
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_withdrawn_response.json",
            decode: { try decodeCommandResponse($0) },
            encode: { try encodeCommandResponseJSON($0) }
        ) { root in
            root["futureResponseField"] = true
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            result["futureResultField"] = "ignored"
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = 42
            result["content"] = content
            root["result"] = result
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_revised_event.json",
            decode: { try decodeCardRevisedEvent($0) },
            encode: { try encodeCardRevisedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = "ignored"
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_withdrawn_event.json",
            decode: { try decodeCardWithdrawnEvent($0) },
            encode: { try encodeCardWithdrawnEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = "ignored"
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }
    }

    func testCardResolutionResultWireValues() throws {
        let reply = try decodeCardResolutionResult(#"{"type":"reply_choice"}"#)
        if case .replyChoice = reply {
        } else {
            XCTFail("expected reply_choice result")
        }
        XCTAssertEqual(
            try encodeCardResolutionResultJSON(reply),
            #"{"type":"reply_choice"}"# + "\n"
        )

        let succeeded = try decodeCardResolutionResult(
            #"{"content":{"effect":{"content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"},"type":"retry_turn"}},"type":"effect_succeeded"}"#
        )
        if case .effectSucceeded(let payload) = succeeded {
            if case .retryTurn(let effect) = payload.effect {
                XCTAssertEqual(effect.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
            } else {
                XCTFail("expected retry_turn effect")
            }
        } else {
            XCTFail("expected effect_succeeded result")
        }
        let succeededEncoded = try encodeCardResolutionResultJSON(succeeded)
        XCTAssertEqual(
            succeededEncoded,
            #"{"content":{"effect":{"content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"},"type":"retry_turn"}},"type":"effect_succeeded"}"# + "\n"
        )
        XCTAssertEqual(
            try encodeCardResolutionResultJSON(
                try decodeCardResolutionResult(succeededEncoded)
            ),
            succeededEncoded
        )

        let failed = try decodeCardResolutionResult(
            #"{"content":{"effect":{"content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901","provider":"zai","targetRole":"drone"},"type":"use_other_provider"},"message":"provider is not configured"},"type":"effect_failed"}"#
        )
        if case .effectFailed(let payload) = failed {
            if case .useOtherProvider(let effect) = payload.effect {
                XCTAssertEqual(effect.targetRole, .drone)
                XCTAssertEqual(effect.provider, .zai)
                XCTAssertEqual(effect.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
            } else {
                XCTFail("expected use_other_provider effect")
            }
            XCTAssertEqual(payload.message, "provider is not configured")
        } else {
            XCTFail("expected effect_failed result")
        }
        let failedEncoded = try encodeCardResolutionResultJSON(failed)
        XCTAssertEqual(
            failedEncoded,
            #"{"content":{"effect":{"content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901","provider":"zai","targetRole":"drone"},"type":"use_other_provider"},"message":"provider is not configured"},"type":"effect_failed"}"# + "\n"
        )
        XCTAssertEqual(
            try encodeCardResolutionResultJSON(
                try decodeCardResolutionResult(failedEncoded)
            ),
            failedEncoded
        )

        XCTAssertThrowsError(try decodeCardResolutionResult(#"{"type":"future_result"}"#))
        XCTAssertThrowsError(try decodeCardResolutionResult(#"{"type":"effect_succeeded"}"#))
        XCTAssertThrowsError(
            try decodeCardResolutionResult(
                #"{"type":"effect_succeeded","content":{"effect":{"type":"retry_turn"}}}"#
            )
        )
        XCTAssertThrowsError(try decodeCardResolutionResult("{}"))
    }

    func testWakeEnumsWireValues() {
        for rawValue in ["mind", "drone"] {
            XCTAssertEqual(WakeRecipient(rawValue: rawValue)?.rawValue, rawValue)
        }
        XCTAssertNil(WakeRecipient(rawValue: "future_recipient"))

        for rawValue in [
            "drone_report",
            "drone_failed",
            "drone_cancelled",
            "drone_card",
            "card_answered",
            "card_replied",
        ] {
            XCTAssertEqual(WakeKind(rawValue: rawValue)?.rawValue, rawValue)
        }
        XCTAssertNil(WakeKind(rawValue: "future_kind"))

        for rawValue in ["pending", "delivered", "acknowledged"] {
            XCTAssertEqual(WakeStatus(rawValue: rawValue)?.rawValue, rawValue)
        }
        XCTAssertNil(WakeStatus(rawValue: "future_status"))
    }

    func testWakePayloadUnknownTagRejected() {
        XCTAssertThrowsError(try decodeWakePayload(#"{"type":"future_wake"}"#))
        XCTAssertThrowsError(try decodeWakePayload(#"{"type":"card_answered"}"#))
        XCTAssertThrowsError(try decodeWakePayload("{}"))
    }

    func testWebSocketFramesUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "ws_hello.json",
            decode: { try decodeHelloFrame($0) },
            encode: { try encodeHelloFrameJSON($0) }
        ) { root in
            root["futureFrameField"] = true
        }

        try assertUnknownFieldsIgnored(
            fixture: "ws_welcome.json",
            decode: { try decodeWelcomeFrame($0) },
            encode: { try encodeWelcomeFrameJSON($0) }
        ) { root in
            root["futureFrameField"] = ["ignored": true]
        }

        try assertUnknownFieldsIgnored(
            fixture: "ws_error.json",
            decode: { try decodeErrorFrame($0) },
            encode: { try encodeErrorFrameJSON($0) }
        ) { root in
            root["futureFrameField"] = true
            var error = try XCTUnwrap(root["error"] as? [String: Any])
            error["futureErrorField"] = "ignored"
            root["error"] = error
        }

        try assertUnknownFieldsIgnored(
            fixture: "ws_stream.json",
            decode: { try decodeStreamFrame($0) },
            encode: { try encodeStreamFrameJSON($0) }
        ) { root in
            root["futureFrameField"] = true
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = "ignored"
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "ws_subscribe_stream.json",
            decode: { try decodeSubscribeStreamFrame($0) },
            encode: { try encodeSubscribeStreamFrameJSON($0) }
        ) { root in
            root["futureFrameField"] = true
            var topic = try XCTUnwrap(root["topic"] as? [String: Any])
            topic["futureTopicField"] = "ignored"
            root["topic"] = topic
        }
    }

    func testCardAuthorRawValues() {
        let rawValues = ["mind", "drone", "host"]
        for rawValue in rawValues {
            let author = CardAuthor(rawValue: rawValue)
            XCTAssertNotNil(author, "missing CardAuthor raw value: \(rawValue)")
            XCTAssertEqual(author?.rawValue, rawValue)
        }
    }

    func testCardStatusRawValues() {
        let rawValues = ["open", "answered", "withdrawn"]
        for rawValue in rawValues {
            let status = CardStatus(rawValue: rawValue)
            XCTAssertNotNil(status, "missing CardStatus raw value: \(rawValue)")
            XCTAssertEqual(status?.rawValue, rawValue)
        }
    }

    func testCheckStatusRawValues() throws {
        let rawValues = ["running", "passed", "failed", "skipped", "unknown"]
        for rawValue in rawValues {
            let status = CheckStatus(rawValue: rawValue)
            XCTAssertNotNil(status, "missing CheckStatus raw value: \(rawValue)")
            XCTAssertEqual(status?.rawValue, rawValue)
        }
        XCTAssertNil(CheckStatus(rawValue: "future_status"))
        XCTAssertThrowsError(try decodeCheckStatus(#""future_status""#))
        XCTAssertThrowsError(try decodeCheckStatus(#""Passed""#))
        XCTAssertThrowsError(try decodeCheckStatus(#""""#))
        XCTAssertThrowsError(try decodeCheckStatus("1"))
        XCTAssertThrowsError(try decodeCheckStatus("null"))
        XCTAssertThrowsError(try decodeCardCheck(#"{"name":"ci","status":"flaky"}"#))
    }

    func testCheckSourceRawValues() throws {
        for rawValue in ["local", "github"] {
            let source = CheckSource(rawValue: rawValue)
            XCTAssertNotNil(source, "missing CheckSource raw value: \(rawValue)")
            XCTAssertEqual(source?.rawValue, rawValue)
        }
        XCTAssertNil(CheckSource(rawValue: "future_source"))
        XCTAssertThrowsError(try decodeCheckSource(#""future_source""#))
        XCTAssertThrowsError(try decodeCheckSource(#""GitHub""#))
        XCTAssertThrowsError(try decodeCheckSource(#""""#))
        XCTAssertThrowsError(try decodeCheckSource("1"))
        XCTAssertThrowsError(try decodeCheckSource("null"))
    }

    func testCardEffectWireValues() throws {
        let cutoffId = "0190d8f0-0000-7000-8000-000000000901"

        let open = try decodeCardEffect(
            #"{"content":{"provider":"deepseek"},"type":"open_provider_settings"}"#
        )
        guard case .openProviderSettings(let openPayload) = open else {
            XCTFail("expected open_provider_settings effect")
            return
        }
        XCTAssertEqual(openPayload.provider, .deepseek)
        XCTAssertEqual(
            try encodeCardEffectJSON(open),
            #"{"content":{"provider":"deepseek"},"type":"open_provider_settings"}"# + "\n"
        )

        let retry = try decodeCardEffect(
            #"{"content":{"cutoffId":"\#(cutoffId)"},"type":"retry_turn"}"#
        )
        guard case .retryTurn(let retryPayload) = retry else {
            XCTFail("expected retry_turn effect")
            return
        }
        XCTAssertEqual(retryPayload.cutoffId, cutoffId)
        XCTAssertEqual(
            try encodeCardEffectJSON(retry),
            #"{"content":{"cutoffId":"\#(cutoffId)"},"type":"retry_turn"}"# + "\n"
        )

        let useOther = try decodeCardEffect(
            #"{"content":{"cutoffId":"\#(cutoffId)","provider":"zai","targetRole":"drone"},"type":"use_other_provider"}"#
        )
        guard case .useOtherProvider(let useOtherPayload) = useOther else {
            XCTFail("expected use_other_provider effect")
            return
        }
        XCTAssertEqual(useOtherPayload.targetRole, .drone)
        XCTAssertEqual(useOtherPayload.provider, .zai)
        XCTAssertEqual(useOtherPayload.cutoffId, cutoffId)
        XCTAssertEqual(
            try encodeCardEffectJSON(useOther),
            #"{"content":{"cutoffId":"\#(cutoffId)","provider":"zai","targetRole":"drone"},"type":"use_other_provider"}"# + "\n"
        )

        let useOtherNull = try decodeCardEffect(
            #"{"content":{"cutoffId":null,"provider":"zai","targetRole":"special_circumstances"},"type":"use_other_provider"}"#
        )
        guard case .useOtherProvider(let useOtherNullPayload) = useOtherNull else {
            XCTFail("expected use_other_provider effect")
            return
        }
        XCTAssertEqual(useOtherNullPayload.targetRole, .specialCircumstances)
        XCTAssertEqual(useOtherNullPayload.provider, .zai)
        XCTAssertNil(useOtherNullPayload.cutoffId)
        XCTAssertEqual(
            try encodeCardEffectJSON(useOtherNull),
            #"{"content":{"cutoffId":null,"provider":"zai","targetRole":"special_circumstances"},"type":"use_other_provider"}"# + "\n"
        )

        let startNew = try decodeCardEffect(
            #"{"content":{"cutoffId":"\#(cutoffId)"},"type":"start_new_session"}"#
        )
        guard case .startNewSession(let startNewPayload) = startNew else {
            XCTFail("expected start_new_session effect")
            return
        }
        XCTAssertEqual(startNewPayload.cutoffId, cutoffId)
        XCTAssertEqual(
            try encodeCardEffectJSON(startNew),
            #"{"content":{"cutoffId":"\#(cutoffId)"},"type":"start_new_session"}"# + "\n"
        )

        XCTAssertThrowsError(try decodeCardEffect(#"{"type":"future_effect"}"#))
        XCTAssertThrowsError(try decodeCardEffect(#"{"content":{},"type":"future_effect"}"#))
        XCTAssertThrowsError(try decodeCardEffect("{}"))
        XCTAssertThrowsError(try decodeCardEffect(#"{"type":1}"#))
        XCTAssertThrowsError(try decodeCardEffect(#"{"type":"open_provider_settings"}"#))
        XCTAssertThrowsError(try decodeCardEffect(#"{"content":{},"type":"open_provider_settings"}"#))
        XCTAssertThrowsError(
            try decodeCardEffect(
                #"{"content":{"provider":"bogus"},"type":"open_provider_settings"}"#
            )
        )
        XCTAssertThrowsError(try decodeCardEffect(#"{"type":"retry_turn"}"#))
        XCTAssertThrowsError(try decodeCardEffect(#"{"content":{},"type":"retry_turn"}"#))
        XCTAssertThrowsError(
            try decodeCardEffect(
                #"{"content":{"provider":"zai","targetRole":"drone","cutoffId":7},"type":"use_other_provider"}"#
            )
        )
        XCTAssertThrowsError(try decodeCardEffect(#"{"content":{},"type":"start_new_session"}"#))
    }

    func testCardEffectUnknownTagRejected() {
        XCTAssertThrowsError(try decodeCardEffect(#"{"type":"future_effect"}"#))
        XCTAssertThrowsError(try decodeCardEffect(#"{"type":"open_provider_settings_extra"}"#))
        XCTAssertThrowsError(try decodeCardEffect("{}"))
        XCTAssertThrowsError(try decodeCardEffect(#"{"type":1}"#))
    }

    func testCardDecisionAndNoteDerivationWithoutKind() throws {
        let decisionText = try loadFixture("card.json")
        let decision = try decodeCard(decisionText)
        XCTAssertFalse(decision.actions.isEmpty, "non-empty actions must read as a decision")
        let decisionEncoded = try encodeCardJSON(decision)
        XCTAssertFalse(decisionEncoded.contains("\"kind\""))
        XCTAssertFalse(decisionEncoded.contains("\"body\""))

        let noteText = try loadFixture("card_note.json")
        let note = try decodeCard(noteText)
        XCTAssertTrue(note.actions.isEmpty, "empty actions must read as a note")
        let noteEncoded = try encodeCardJSON(note)
        XCTAssertFalse(noteEncoded.contains("\"kind\""))
        XCTAssertFalse(noteEncoded.contains("\"body\""))

        let snapshotText = try loadFixture("card_snapshot.json")
        let snapshot = try decodeCardSnapshot(snapshotText)
        let snapshotEncoded = try encodeCardSnapshotJSON(snapshot)
        XCTAssertFalse(snapshotEncoded.contains("\"kind\""))
        XCTAssertFalse(snapshotEncoded.contains("\"body\""))
    }

    func testCardFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card.json")
        let card = try decodeCard(fixtureText)

        XCTAssertEqual(card.id, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(card.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(card.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertNil(card.droneId)
        XCTAssertEqual(card.sessionId, "0190d8f0-0000-7000-8000-000000000002")
        XCTAssertEqual(card.author.rawValue, "host")
        XCTAssertEqual(card.title, "Could not reach DeepSeek")
        XCTAssertEqual(card.status.rawValue, "open")
        XCTAssertEqual(card.currentRevisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(card.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertEqual(card.updatedAt, "2026-12-16T16:50:20.617Z")
        XCTAssertNil(card.readAt)
        XCTAssertNil(card.answeredAt)
        XCTAssertNil(card.withdrawnAt)
        XCTAssertEqual(card.actions.count, 2)
        XCTAssertNil(card.evidence)

        let effectAction = card.actions[0]
        XCTAssertEqual(effectAction.id, "action_retry")
        XCTAssertEqual(effectAction.label, "Try again")
        XCTAssertNil(effectAction.`default`)
        XCTAssertEqual(effectAction.danger, false)
        XCTAssertEqual(effectAction.declines, false)
        if case .some(.retryTurn(let effect)) = effectAction.effect {
            XCTAssertEqual(effect.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
        } else {
            XCTFail("expected retry_turn effect")
        }

        let replyAction = card.actions[1]
        XCTAssertEqual(replyAction.id, "action_wait")
        XCTAssertEqual(replyAction.label, "Keep waiting")
        XCTAssertEqual(replyAction.`default`, true)
        XCTAssertNil(replyAction.danger)
        XCTAssertNil(replyAction.declines)
        XCTAssertNil(replyAction.effect)

        let encodedCard = try encodeCardJSON(card)
        XCTAssertFalse(encodedCard.contains("\"evidence\""))
        assertFixtureBytes(encodedCard, equalsFixture: fixtureText)
    }

    func testCardNoteFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_note.json")
        let card = try decodeCard(fixtureText)

        XCTAssertEqual(card.id, "0190d8f0-0000-7000-8000-000000000111")
        XCTAssertEqual(card.author.rawValue, "mind")
        XCTAssertEqual(card.status.rawValue, "open")
        XCTAssertEqual(card.title, "Plan ready")
        XCTAssertEqual(card.readAt, "2026-12-16T16:52:00.000Z")
        XCTAssertNil(card.answeredAt)
        XCTAssertNil(card.withdrawnAt)
        XCTAssertNil(card.droneId)
        XCTAssertNil(card.sessionId)
        XCTAssertTrue(card.actions.isEmpty)
        XCTAssertNil(card.evidence)

        let encodedCard = try encodeCardJSON(card)
        XCTAssertFalse(encodedCard.contains("\"evidence\""))
        assertFixtureBytes(encodedCard, equalsFixture: fixtureText)
    }

    func testCardMessageFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_message.json")
        let message = try decodeCardMessage(fixtureText)

        XCTAssertEqual(message.id, "0190d8f0-0000-7000-8000-000000000104")
        XCTAssertEqual(message.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(message.author.rawValue, "host")
        XCTAssertEqual(message.body, "Retrying with the other provider.")
        XCTAssertEqual(message.createdAt, "2026-12-16T16:51:00.000Z")

        assertFixtureBytes(try encodeCardMessageJSON(message), equalsFixture: fixtureText)
    }

    func testCardMessagesResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_messages_response.json")
        let response = try decodeCardMessagesResponse(fixtureText)

        XCTAssertFalse(response.hasMore)
        XCTAssertEqual(response.messages.count, 1)
        XCTAssertEqual(response.messages[0].id, "0190d8f0-0000-7000-8000-000000000104")

        assertFixtureBytes(
            try encodeCardMessagesResponseJSON(response),
            equalsFixture: fixtureText
        )
    }

    func testCardRevisionFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_revision.json")
        let revision = try decodeCardRevision(fixtureText)

        XCTAssertEqual(revision.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(revision.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(revision.body, "<p>Try again when ready.</p>")
        XCTAssertEqual(
            revision.sha256,
            "4a8f86f0736c35aa5f61fb30e6f12374fab3bf969893c539e087f499cfa6962a"
        )
        XCTAssertEqual(revision.revisionNumber, 1)
        XCTAssertEqual(revision.createdAt, "2026-12-16T16:50:20.617Z")

        assertFixtureBytes(try encodeCardRevisionJSON(revision), equalsFixture: fixtureText)
    }

    func testCardRevisionMediaScriptsFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_revision_media_scripts.json")
        let revision = try decodeCardRevision(fixtureText)

        XCTAssertEqual(revision.revisionId, "0190d8f0-0000-7000-8000-000000000132")
        XCTAssertEqual(revision.cardId, "0190d8f0-0000-7000-8000-000000000131")
        XCTAssertEqual(
            revision.sha256,
            "8575d72b0cfc5fb2b3a7209893bbbd56c0db0575183e063704fd19fe5eebd934"
        )
        XCTAssertEqual(revision.revisionNumber, 2)
        XCTAssertEqual(revision.createdAt, "2026-12-16T16:55:00.000Z")
        XCTAssertTrue(revision.body.contains("data:image/png;base64,"))
        XCTAssertTrue(revision.body.contains("data:image/jpeg;base64,"))
        XCTAssertTrue(revision.body.contains("data:image/gif;base64,"))
        XCTAssertTrue(revision.body.contains("data:image/webp;base64,"))
        XCTAssertEqual(revision.body.components(separatedBy: "<script>").count - 1, 2)
        XCTAssertFalse(revision.body.contains("\r"))
        XCTAssertEqual(
            revision.body,
            #"<img src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="><img src="data:image/jpeg;base64,/9j/4AAQSkZJRgABAQEAYABgAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q=="><img src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"><img src="data:image/webp;base64,UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEADsD+JaQAA3AAAAAA"><script>console.log("one");</script><script>const x = 1 + 1;</script>"#
        )

        assertFixtureBytes(try encodeCardRevisionJSON(revision), equalsFixture: fixtureText)
    }

    func testCardActionFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_action.json")
        let action = try decodeCardAction(fixtureText)

        XCTAssertEqual(action.id, "action_open_settings")
        XCTAssertEqual(action.label, "Open Settings")
        XCTAssertEqual(action.`default`, true)
        XCTAssertEqual(action.danger, false)
        XCTAssertEqual(action.declines, false)
        if case .some(.openProviderSettings(let effect)) = action.effect {
            XCTAssertEqual(effect.provider, .deepseek)
        } else {
            XCTFail("expected open_provider_settings effect")
        }

        assertFixtureBytes(try encodeCardActionJSON(action), equalsFixture: fixtureText)
    }

    func testCardEffectFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_effect.json")
        let effect = try decodeCardEffect(fixtureText)

        if case .retryTurn(let payload) = effect {
            XCTAssertEqual(payload.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
        } else {
            XCTFail("expected retry_turn effect")
        }
        assertFixtureBytes(try encodeCardEffectJSON(effect), equalsFixture: fixtureText)
    }

    func testCardEffectUseOtherProviderFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_effect_use_other_provider.json")
        let effect = try decodeCardEffect(fixtureText)

        if case .useOtherProvider(let payload) = effect {
            XCTAssertEqual(payload.targetRole, .specialCircumstances)
            XCTAssertEqual(payload.provider, .zai)
            XCTAssertNil(payload.cutoffId)
        } else {
            XCTFail("expected use_other_provider effect")
        }
        assertFixtureBytes(try encodeCardEffectJSON(effect), equalsFixture: fixtureText)
    }

    func testCardSnapshotFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_snapshot.json")
        let snapshot = try decodeCardSnapshot(fixtureText)

        XCTAssertEqual(snapshot.id, "0190d8f0-0000-7000-8000-000000000121")
        XCTAssertNil(snapshot.projectId)
        XCTAssertNil(snapshot.taskId)
        XCTAssertNil(snapshot.droneId)
        XCTAssertNil(snapshot.sessionId)
        XCTAssertEqual(snapshot.author.rawValue, "host")
        XCTAssertEqual(snapshot.title, "Snapshot card")
        XCTAssertEqual(snapshot.status.rawValue, "open")
        XCTAssertEqual(snapshot.currentRevisionId, "0190d8f0-0000-7000-8000-000000000122")
        XCTAssertEqual(snapshot.actions.count, 1)
        XCTAssertEqual(snapshot.actions[0].id, "action_acknowledge")
        XCTAssertEqual(snapshot.actions[0].`default`, true)
        XCTAssertNil(snapshot.readAt)
        XCTAssertNil(snapshot.answeredAt)
        XCTAssertNil(snapshot.withdrawnAt)
        XCTAssertEqual(snapshot.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertEqual(snapshot.updatedAt, "2026-12-16T16:50:20.617Z")
        XCTAssertNil(snapshot.evidence)

        let encodedSnapshot = try encodeCardSnapshotJSON(snapshot)
        XCTAssertFalse(encodedSnapshot.contains("\"evidence\""))
        assertFixtureBytes(encodedSnapshot, equalsFixture: fixtureText)
    }

    func testCardEvidenceFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_evidence.json")
        let evidence = try decodeCardEvidence(fixtureText)

        XCTAssertEqual(evidence.whatChanged, "Added typed Card evidence and check projection")
        XCTAssertEqual(evidence.verified, "Rust contract and core tests pass")
        XCTAssertEqual(evidence.risk, "Low; additive fields with absent-by-default encoding")
        XCTAssertEqual(evidence.notDone, "Desktop and iOS host chrome rendering")

        XCTAssertEqual(evidence.pictures.before.count, 1)
        let before = try XCTUnwrap(evidence.pictures.before.first)
        XCTAssertEqual(before.artifactId, "0190d8f0-0000-7000-8000-000000000201")
        XCTAssertEqual(before.caption, "Before")
        XCTAssertEqual(before.alt, "Card without evidence")
        XCTAssertNil(before.isNew)

        XCTAssertEqual(evidence.pictures.after.count, 1)
        let after = try XCTUnwrap(evidence.pictures.after.first)
        XCTAssertEqual(after.artifactId, "0190d8f0-0000-7000-8000-000000000202")
        XCTAssertEqual(after.caption, "After")
        XCTAssertEqual(after.alt, "Card showing evidence rows")
        XCTAssertEqual(after.isNew, true)

        XCTAssertEqual(evidence.checks.count, 2)
        let firstCheck = evidence.checks[0]
        XCTAssertEqual(firstCheck.name, "cargo test -p tessik-core")
        XCTAssertEqual(firstCheck.status.rawValue, "passed")
        XCTAssertEqual(firstCheck.summary, "All core tests passed")
        XCTAssertEqual(firstCheck.logArtifactId, "0190d8f0-0000-7000-8000-000000000203")
        let secondCheck = evidence.checks[1]
        XCTAssertEqual(secondCheck.name, "swift test")
        XCTAssertEqual(secondCheck.status.rawValue, "skipped")
        XCTAssertEqual(secondCheck.summary, "Updated in a later unit")
        XCTAssertNil(secondCheck.logArtifactId)

        assertFixtureBytes(try encodeCardEvidenceJSON(evidence), equalsFixture: fixtureText)
    }

    func testCardWithEvidenceFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_with_evidence.json")
        let card = try decodeCard(fixtureText)

        XCTAssertEqual(card.id, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(card.actions.count, 2)
        let evidence = try XCTUnwrap(card.evidence)
        let evidenceFixture = try loadFixture("card_evidence.json")
        XCTAssertEqual(try encodeCardEvidenceJSON(evidence), evidenceFixture)

        assertFixtureBytes(try encodeCardJSON(card), equalsFixture: fixtureText)
    }

    func testCardSnapshotWithEvidenceFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_snapshot_with_evidence.json")
        let snapshot = try decodeCardSnapshot(fixtureText)

        XCTAssertEqual(snapshot.id, "0190d8f0-0000-7000-8000-000000000121")
        let evidence = try XCTUnwrap(snapshot.evidence)
        let full = try decodeCardEvidence(try loadFixture("card_evidence.json"))

        XCTAssertEqual(
            try encodeCardPicturesJSON(evidence.pictures),
            try encodeCardPicturesJSON(full.pictures)
        )
        XCTAssertEqual(evidence.checks.count, full.checks.count)
        for (actual, expected) in zip(evidence.checks, full.checks) {
            XCTAssertEqual(actual.name, expected.name)
            XCTAssertEqual(actual.status.rawValue, expected.status.rawValue)
            XCTAssertEqual(actual.summary, expected.summary)
            XCTAssertEqual(actual.logArtifactId, expected.logArtifactId)
        }

        let fixtureObject = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(fixtureText.utf8)) as? [String: Any]
        )
        let rawEvidence = try XCTUnwrap(fixtureObject["evidence"])
        let rawEvidenceData = try JSONSerialization.data(
            withJSONObject: rawEvidence,
            options: [.sortedKeys]
        )
        let standalone = try decodeCardEvidenceSnapshot(rawEvidenceData)
        XCTAssertEqual(
            try encodeCardPicturesJSON(standalone.pictures),
            try encodeCardPicturesJSON(full.pictures)
        )
        XCTAssertEqual(standalone.checks.count, full.checks.count)

        let encodedSnapshot = try encodeCardSnapshotJSON(snapshot)
        let encodedObject = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(encodedSnapshot.utf8)) as? [String: Any]
        )
        let encodedEvidence = try XCTUnwrap(encodedObject["evidence"] as? [String: Any])
        XCTAssertEqual(Array(encodedEvidence.keys).sorted(), ["checks", "pictures"])
        for narrative in ["whatChanged", "verified", "risk", "notDone"] {
            XCTAssertNil(encodedEvidence[narrative], "snapshot evidence must omit \(narrative)")
        }

        assertFixtureBytes(encodedSnapshot, equalsFixture: fixtureText)
    }

    func testCheckFactLocalFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("check_fact_local.json")
        let fact = try decodeCheckFact(fixtureText)

        XCTAssertEqual(fact.id, "0190d8f0-0000-7000-8000-000000000301")
        XCTAssertEqual(fact.repoId, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertNil(fact.taskId)
        XCTAssertNil(fact.droneId)
        XCTAssertEqual(fact.commitSha, "0123456789abcdef0123456789abcdef01234567")
        XCTAssertEqual(fact.source.rawValue, "local")
        XCTAssertEqual(fact.name, "cargo test -p tessik-core")
        XCTAssertEqual(fact.status.rawValue, "passed")
        XCTAssertEqual(fact.summary, "All core tests passed")
        XCTAssertNil(fact.externalId)
        XCTAssertEqual(fact.logArtifactId, "0190d8f0-0000-7000-8000-000000000203")
        XCTAssertNil(fact.changeRef)
        XCTAssertEqual(fact.observedAt, "2026-12-20T10:15:30.000Z")

        XCTAssertTrue(fixtureText.contains("\"taskId\":null"))
        XCTAssertTrue(fixtureText.contains("\"droneId\":null"))
        XCTAssertFalse(fixtureText.contains("externalId"))
        XCTAssertFalse(fixtureText.contains("changeRef"))
        assertFixtureBytes(try encodeCheckFactJSON(fact), equalsFixture: fixtureText)
    }

    func testCheckFactGithubFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("check_fact_github.json")
        let fact = try decodeCheckFact(fixtureText)

        XCTAssertEqual(fact.id, "0190d8f0-0000-7000-8000-000000000302")
        XCTAssertEqual(fact.repoId, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(fact.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(fact.droneId, "0190d8f0-0000-7000-8000-000000000005")
        XCTAssertEqual(fact.commitSha, "fedcba9876543210fedcba9876543210fedcba98")
        XCTAssertEqual(fact.source.rawValue, "github")
        XCTAssertEqual(fact.name, "CI / build")
        XCTAssertEqual(fact.status.rawValue, "failed")
        XCTAssertEqual(fact.summary, "1 failing job")
        XCTAssertEqual(fact.externalId, "check-run:98765")
        XCTAssertEqual(fact.logArtifactId, "0190d8f0-0000-7000-8000-000000000203")
        XCTAssertEqual(fact.changeRef, "owner/repo#42")
        XCTAssertEqual(fact.observedAt, "2026-12-20T11:00:00.000Z")

        assertFixtureBytes(try encodeCheckFactJSON(fact), equalsFixture: fixtureText)
    }

    func testCheckFactRefusesUnknownStatusAndSource() throws {
        let invalidStatus = try mutateFixture("check_fact_local.json") { root in
            root["status"] = "flaky"
        }
        XCTAssertThrowsError(try decodeCheckFact(invalidStatus))

        let invalidSource = try mutateFixture("check_fact_local.json") { root in
            root["source"] = "gitlab"
        }
        XCTAssertThrowsError(try decodeCheckFact(invalidSource))

        let missingSummary = try mutateFixture("check_fact_local.json") { root in
            root.removeValue(forKey: "summary")
        }
        XCTAssertThrowsError(try decodeCheckFact(missingSummary))
    }

    func testCardCreatedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("card_created_event.json")
        let event = try decodeCardCreatedEvent(fixtureText)

        XCTAssertEqual(event.seq, 1)
        XCTAssertEqual(event.type, "card_created")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:50:20.617Z")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000002")
        XCTAssertNil(event.refs.droneId)
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "open")

        assertFixtureBytes(try encodeCardCreatedEventJSON(event), equalsFixture: fixtureText)
    }

    func testCardUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "card.json",
            decode: { try decodeCard($0) },
            encode: { try encodeCardJSON($0) }
        ) { root in
            root["kind"] = "decision"
            root["body"] = "ignored"
            root["futureCardField"] = ["nested": true]
            var actions = try XCTUnwrap(root["actions"] as? [[String: Any]])
            var action = try XCTUnwrap(actions.first)
            action["futureActionField"] = true
            var effect = try XCTUnwrap(action["effect"] as? [String: Any])
            effect["futureEffectField"] = "ignored"
            action["effect"] = effect
            actions[0] = action
            root["actions"] = actions
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_note.json",
            decode: { try decodeCard($0) },
            encode: { try encodeCardJSON($0) }
        ) { root in
            root["kind"] = "note"
            root["futureCardField"] = true
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_revision.json",
            decode: { try decodeCardRevision($0) },
            encode: { try encodeCardRevisionJSON($0) }
        ) { root in
            root["futureRevisionField"] = [1, 2, 3]
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_revision_media_scripts.json",
            decode: { try decodeCardRevision($0) },
            encode: { try encodeCardRevisionJSON($0) }
        ) { root in
            root["futureRevisionField"] = "ignored"
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_action.json",
            decode: { try decodeCardAction($0) },
            encode: { try encodeCardActionJSON($0) }
        ) { root in
            root["futureActionFlag"] = "ignored"
            var effect = try XCTUnwrap(root["effect"] as? [String: Any])
            effect["futureEffectField"] = 1
            var effectContent = try XCTUnwrap(effect["content"] as? [String: Any])
            effectContent["futureContentField"] = "ignored"
            effect["content"] = effectContent
            root["effect"] = effect
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_effect.json",
            decode: { try decodeCardEffect($0) },
            encode: { try encodeCardEffectJSON($0) }
        ) { root in
            root["futureEffectField"] = ["ignored": true]
            var content = try XCTUnwrap(root["content"] as? [String: Any])
            content["futureContentField"] = "ignored"
            root["content"] = content
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_effect_use_other_provider.json",
            decode: { try decodeCardEffect($0) },
            encode: { try encodeCardEffectJSON($0) }
        ) { root in
            root["futureEffectField"] = ["ignored": true]
            var content = try XCTUnwrap(root["content"] as? [String: Any])
            content["futureContentField"] = "ignored"
            root["content"] = content
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_snapshot.json",
            decode: { try decodeCardSnapshot($0) },
            encode: { try encodeCardSnapshotJSON($0) }
        ) { root in
            root["kind"] = "decision"
            root["body"] = "ignored"
            root["futureSnapshotField"] = true
            var actions = try XCTUnwrap(root["actions"] as? [[String: Any]])
            var action = try XCTUnwrap(actions.first)
            action["futureActionField"] = "ignored"
            actions[0] = action
            root["actions"] = actions
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_created_event.json",
            decode: { try decodeCardCreatedEvent($0) },
            encode: { try encodeCardCreatedEventJSON($0) }
        ) { root in
            root["futureEventField"] = 1
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = "ignored"
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }
    }

    func testCardEvidenceUnknownFieldsIgnored() throws {
        let mutateEvidence: (inout [String: Any]) throws -> Void = { evidence in
            evidence["futureEvidenceField"] = ["ignored": true]
            var pictures = try XCTUnwrap(evidence["pictures"] as? [String: Any])
            pictures["futurePicturesField"] = "ignored"
            var before = try XCTUnwrap(pictures["before"] as? [[String: Any]])
            var beforePicture = try XCTUnwrap(before.first)
            beforePicture["futurePictureField"] = 1
            before[0] = beforePicture
            pictures["before"] = before
            var after = try XCTUnwrap(pictures["after"] as? [[String: Any]])
            var afterPicture = try XCTUnwrap(after.first)
            afterPicture["futurePictureField"] = 2
            after[0] = afterPicture
            pictures["after"] = after
            evidence["pictures"] = pictures
            var checks = try XCTUnwrap(evidence["checks"] as? [[String: Any]])
            var check = try XCTUnwrap(checks.first)
            check["futureCheckField"] = 3
            checks[0] = check
            evidence["checks"] = checks
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_evidence.json",
            decode: { try decodeCardEvidence($0) },
            encode: { try encodeCardEvidenceJSON($0) },
            mutate: mutateEvidence
        )

        try assertUnknownFieldsIgnored(
            fixture: "card_with_evidence.json",
            decode: { try decodeCard($0) },
            encode: { try encodeCardJSON($0) }
        ) { root in
            root["futureCardField"] = true
            var evidence = try XCTUnwrap(root["evidence"] as? [String: Any])
            try mutateEvidence(&evidence)
            root["evidence"] = evidence
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_snapshot_with_evidence.json",
            decode: { try decodeCardSnapshot($0) },
            encode: { try encodeCardSnapshotJSON($0) }
        ) { root in
            root["futureSnapshotField"] = true
            var evidence = try XCTUnwrap(root["evidence"] as? [String: Any])
            evidence["whatChanged"] = "ignored narrative"
            evidence["verified"] = "ignored narrative"
            evidence["risk"] = "ignored narrative"
            evidence["notDone"] = "ignored narrative"
            try mutateEvidence(&evidence)
            root["evidence"] = evidence
        }

        try assertUnknownFieldsIgnored(
            fixture: "check_fact_local.json",
            decode: { try decodeCheckFact($0) },
            encode: { try encodeCheckFactJSON($0) }
        ) { root in
            root["futureCheckFactField"] = "ignored"
        }

        try assertUnknownFieldsIgnored(
            fixture: "check_fact_github.json",
            decode: { try decodeCheckFact($0) },
            encode: { try encodeCheckFactJSON($0) }
        ) { root in
            root["futureCheckFactField"] = ["ignored": true]
        }
    }

    private static let bridgeDocumentId = "0190d8f0-0000-7000-8000-000000000102"

    func testBridgeReadyFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_ready.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .ready(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.protocolVersion, "1.0.0")
        default:
            XCTFail("expected ready bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeInitFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_init.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .`init`(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.theme.rawValue, "dark")
            XCTAssertEqual(content.textScale, 100)
            XCTAssertEqual(content.answers.count, 1)
            XCTAssertEqual(content.answers[0].name, "q1")
            XCTAssertEqual(content.answers[0].value, "Yes")
            XCTAssertEqual(content.draft.count, 1)
            XCTAssertEqual(content.draft[0].name, "q2")
            XCTAssertEqual(content.draft[0].value, "draft")
            XCTAssertEqual(content.surface.actionIds, ["approve"])
            XCTAssertEqual(content.surface.questions, ["q1", "q2"])
            XCTAssertEqual(content.surface.reads, ["read-1"])
            XCTAssertEqual(content.surface.expandParts, ["part-1"])
            XCTAssertEqual(content.surface.openerArtifacts, ["artifact-1"])
            XCTAssertEqual(content.surface.openerExternalLinks, ["https://example.com/docs"])
            XCTAssertTrue(content.surface.openerDraftInsertion)
            XCTAssertEqual(content.expandState, "part-1")
            XCTAssertTrue(content.held)
        default:
            XCTFail("expected init bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeThemeFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_theme.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .theme(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.theme.rawValue, "dark")
        default:
            XCTFail("expected theme bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeResizeFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_resize.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .resize(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.height, 640)
        default:
            XCTFail("expected resize bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeActivateFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_activate.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .activate(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
        default:
            XCTFail("expected activate bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgePingFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_ping.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .ping(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
        default:
            XCTFail("expected ping bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgePongFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_pong.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .pong(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
        default:
            XCTFail("expected pong bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeCollectFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_collect.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .collect(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.requestId, "req-1")
        default:
            XCTFail("expected collect bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeCollectedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_collected.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .collected(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.requestId, "req-1")
            XCTAssertEqual(content.values.count, 2)
            XCTAssertEqual(content.values[0].name, "q1")
            XCTAssertEqual(content.values[0].value, "Yes")
            XCTAssertEqual(content.values[1].name, "q2")
            XCTAssertEqual(content.values[1].value, "draft")
        default:
            XCTFail("expected collected bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeActionFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_action.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .action(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.actionId, "approve")
            XCTAssertEqual(content.value, "confirm")
        default:
            XCTFail("expected action bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeReadTextFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_read_text.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .readText(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.requestId, "req-2")
            XCTAssertEqual(content.targetId, "read-1")
        default:
            XCTFail("expected read_text bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeReadTextResultFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_read_text_result.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .readTextResult(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.requestId, "req-2")
            XCTAssertEqual(content.targetId, "read-1")
            XCTAssertEqual(content.text, "Read text")
        default:
            XCTFail("expected read_text_result bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeExpandRequestFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_expand_request.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .expandRequest(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.partId, "part-1")
            XCTAssertEqual(content.state, "expanded")
        default:
            XCTFail("expected expand_request bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeFindPageFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_find_page.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .findPage(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.pageIndex, 1)
            XCTAssertEqual(content.words, ["alpha", "beta"])
        default:
            XCTFail("expected find_page bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeFindMarksFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_find_marks.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .findMarks(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.pageIndex, 1)
            XCTAssertEqual(content.marks, [10, 240])
            XCTAssertEqual(content.count, 2)
        default:
            XCTFail("expected find_marks bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeKeyOfferFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_key_offer.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .keyOffer(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.key, "k")
            XCTAssertEqual(content.code, "KeyK")
            XCTAssertTrue(content.ctrlKey)
            XCTAssertFalse(content.altKey)
            XCTAssertTrue(content.shiftKey)
            XCTAssertFalse(content.metaKey)
        default:
            XCTFail("expected key_offer bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeOpenerRequestFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("bridge_opener_request.json")
        let envelope = try decodeBridgeEnvelope(fixtureText)

        switch envelope {
        case .openerRequest(let content):
            XCTAssertEqual(content.documentId, Self.bridgeDocumentId)
            XCTAssertEqual(content.kind, .artifactViewer)
            XCTAssertEqual(content.value, "artifact-1")
        default:
            XCTFail("expected opener_request bridge envelope")
        }

        assertFixtureBytes(try encodeBridgeEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testBridgeOpenerKindRawValues() {
        for rawValue in ["artifact_viewer", "draft_insertion", "external_link"] {
            let kind = BridgeOpenerKind(rawValue: rawValue)
            XCTAssertNotNil(kind, "missing BridgeOpenerKind raw value: \(rawValue)")
            XCTAssertEqual(kind?.rawValue, rawValue)
        }
        XCTAssertNil(BridgeOpenerKind(rawValue: "future_opener"))
    }

    func testBridgeThemeRawValues() {
        for rawValue in ["dark", "light"] {
            let theme = BridgeTheme(rawValue: rawValue)
            XCTAssertNotNil(theme, "missing BridgeTheme raw value: \(rawValue)")
            XCTAssertEqual(theme?.rawValue, rawValue)
        }
        XCTAssertNil(BridgeTheme(rawValue: "future_theme"))
    }

    func testBridgeEnvelopeUnknownTagRejected() {
        XCTAssertThrowsError(try decodeBridgeEnvelope(#"{"type":"future_message","content":{}}"#))
        XCTAssertThrowsError(try decodeBridgeEnvelope(#"{"type":"ready"}"#))
        XCTAssertThrowsError(try decodeBridgeEnvelope("{}"))
        XCTAssertThrowsError(try decodeBridgeEnvelope(#"{"type":1,"content":{}}"#))
        XCTAssertThrowsError(try decodeBridgeEnvelope(#"{"type":"theme","content":{"documentId":"d","theme":"future_theme"}}"#))
    }

    func testBridgeUnknownFieldsIgnored() throws {
        let basicMutate: (inout [String: Any]) throws -> Void = { root in
            root["futureEnvelopeField"] = ["ignored": true]
            var content = try XCTUnwrap(root["content"] as? [String: Any])
            content["futureContentField"] = "ignored"
            root["content"] = content
        }

        try assertUnknownFieldsIgnored(
            fixture: "bridge_ready.json",
            decode: { try decodeBridgeEnvelope($0) },
            encode: { try encodeBridgeEnvelopeJSON($0) },
            mutate: basicMutate
        )
        try assertUnknownFieldsIgnored(
            fixture: "bridge_theme.json",
            decode: { try decodeBridgeEnvelope($0) },
            encode: { try encodeBridgeEnvelopeJSON($0) },
            mutate: basicMutate
        )
        try assertUnknownFieldsIgnored(
            fixture: "bridge_resize.json",
            decode: { try decodeBridgeEnvelope($0) },
            encode: { try encodeBridgeEnvelopeJSON($0) },
            mutate: basicMutate
        )
        try assertUnknownFieldsIgnored(
            fixture: "bridge_activate.json",
            decode: { try decodeBridgeEnvelope($0) },
            encode: { try encodeBridgeEnvelopeJSON($0) },
            mutate: basicMutate
        )
        try assertUnknownFieldsIgnored(
            fixture: "bridge_ping.json",
            decode: { try decodeBridgeEnvelope($0) },
            encode: { try encodeBridgeEnvelopeJSON($0) },
            mutate: basicMutate
        )
        try assertUnknownFieldsIgnored(
            fixture: "bridge_pong.json",
            decode: { try decodeBridgeEnvelope($0) },
            encode: { try encodeBridgeEnvelopeJSON($0) },
            mutate: basicMutate
        )
        try assertUnknownFieldsIgnored(
            fixture: "bridge_init.json",
            decode: { try decodeBridgeEnvelope($0) },
            encode: { try encodeBridgeEnvelopeJSON($0) }
        ) { root in
            root["futureEnvelopeField"] = ["ignored": true]
            var content = try XCTUnwrap(root["content"] as? [String: Any])
            content["futureContentField"] = "ignored"
            var answers = try XCTUnwrap(content["answers"] as? [[String: Any]])
            var answer = try XCTUnwrap(answers.first)
            answer["futureAnswerField"] = true
            answers[0] = answer
            content["answers"] = answers
            var draft = try XCTUnwrap(content["draft"] as? [[String: Any]])
            var entry = try XCTUnwrap(draft.first)
            entry["futureDraftField"] = true
            draft[0] = entry
            content["draft"] = draft
            var surface = try XCTUnwrap(content["surface"] as? [String: Any])
            surface["futureSurfaceField"] = "ignored"
            content["surface"] = surface
            root["content"] = content
        }

        let fixtures = [
            "bridge_collect.json",
            "bridge_collected.json",
            "bridge_action.json",
            "bridge_read_text.json",
            "bridge_read_text_result.json",
            "bridge_expand_request.json",
            "bridge_find_page.json",
            "bridge_find_marks.json",
            "bridge_key_offer.json",
            "bridge_opener_request.json",
        ]
        for fixture in fixtures {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeBridgeEnvelope($0) },
                encode: { try encodeBridgeEnvelopeJSON($0) },
                mutate: basicMutate
            )
        }

        try assertUnknownFieldsIgnored(
            fixture: "bridge_collected.json",
            decode: { try decodeBridgeEnvelope($0) },
            encode: { try encodeBridgeEnvelopeJSON($0) }
        ) { root in
            var content = try XCTUnwrap(root["content"] as? [String: Any])
            var values = try XCTUnwrap(content["values"] as? [[String: Any]])
            var value = try XCTUnwrap(values.first)
            value["futureControlValueField"] = true
            values[0] = value
            content["values"] = values
            root["content"] = content
        }
    }

    func testCardReplyAndReadUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "card_message.json",
            decode: { try decodeCardMessage($0) },
            encode: { try encodeCardMessageJSON($0) }
        ) { root in
            root["futureMessageField"] = true
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_messages_response.json",
            decode: { try decodeCardMessagesResponse($0) },
            encode: { try encodeCardMessagesResponseJSON($0) }
        ) { root in
            root["futureResponseField"] = true
            var messages = try XCTUnwrap(root["messages"] as? [[String: Any]])
            var message = try XCTUnwrap(messages.first)
            message["futureMessageField"] = "ignored"
            messages[0] = message
            root["messages"] = messages
        }

        try assertUnknownFieldsIgnored(
            fixture: "reply_to_card_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            command["futureCommandField"] = "ignored"
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 42
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "mark_card_read_command.json",
            decode: { try decodeCommandRequest($0) },
            encode: { try encodeCommandRequestJSON($0) }
        ) { root in
            root["futureRequestField"] = true
            var command = try XCTUnwrap(root["command"] as? [String: Any])
            var content = try XCTUnwrap(command["content"] as? [String: Any])
            content["futureContentField"] = 42
            command["content"] = content
            root["command"] = command
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_replied_response.json",
            decode: { try decodeCommandResponse($0) },
            encode: { try encodeCommandResponseJSON($0) }
        ) { root in
            root["futureResponseField"] = true
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            result["futureResultField"] = "ignored"
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = 42
            result["content"] = content
            root["result"] = result
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_read_response.json",
            decode: { try decodeCommandResponse($0) },
            encode: { try encodeCommandResponseJSON($0) }
        ) { root in
            root["futureResponseField"] = true
            var result = try XCTUnwrap(root["result"] as? [String: Any])
            var content = try XCTUnwrap(result["content"] as? [String: Any])
            content["futureContentField"] = 42
            result["content"] = content
            root["result"] = result
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_replied_event.json",
            decode: { try decodeCardRepliedEvent($0) },
            encode: { try encodeCardRepliedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = "ignored"
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "card_read_event.json",
            decode: { try decodeCardReadEvent($0) },
            encode: { try encodeCardReadEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "wake_card_replied.json",
            decode: { try decodeWake($0) },
            encode: { try encodeWakeJSON($0) }
        ) { root in
            root["futureWakeField"] = true
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = "ignored"
            var content = try XCTUnwrap(payload["content"] as? [String: Any])
            content["futureContentField"] = 42
            payload["content"] = content
            root["payload"] = payload
        }
    }

    // MARK: - Session event fixtures

    private func assertSessionEventRoundTrip(
        _ event: SessionEvent,
        equalsFixture fixtureText: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) throws {
        assertFixtureBytes(
            try encodeSessionEventJSON(event),
            equalsFixture: fixtureText,
            file: file,
            line: line
        )
        let encoded = try encodeSessionEvent(event)
        let redecoded = try decodeSessionEvent(encoded)
        assertFixtureBytes(
            try encodeSessionEventJSON(redecoded),
            equalsFixture: fixtureText,
            file: file,
            line: line
        )
    }

    func testSessionUserMessageFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_user_message.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .userMessage(let payload) = event else {
            XCTFail("expected user_message session event")
            return
        }
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000301")
        XCTAssertEqual(payload.text, "Summarize the current task status.")
        XCTAssertFalse(payload.steering)

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionAssistantMessageFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_assistant_message.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .assistantMessage(let payload) = event else {
            XCTFail("expected assistant_message session event")
            return
        }
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000302")
        XCTAssertEqual(payload.stopReason, "stop")
        XCTAssertEqual(payload.blocks.count, 2)
        guard case .text(let textBlock) = payload.blocks[0] else {
            XCTFail("expected first assistant block to be text")
            return
        }
        XCTAssertEqual(textBlock.text, "I reviewed the failing test.")
        guard case .thinking(let thinkingBlock) = payload.blocks[1] else {
            XCTFail("expected second assistant block to be thinking")
            return
        }
        XCTAssertEqual(thinkingBlock.thinking, "First check the fixture bytes.")

        let usage = try XCTUnwrap(payload.usage)
        XCTAssertEqual(usage.inputTokens, 1200)
        XCTAssertEqual(usage.outputTokens, 340)
        XCTAssertEqual(usage.cacheReadTokens, 100)
        XCTAssertEqual(usage.cacheWriteTokens, 50)
        XCTAssertEqual(usage.totalTokens, 1690)
        XCTAssertEqual(usage.reasoningTokens, 80)
        XCTAssertEqual(usage.contextTokens, 2048)
        XCTAssertEqual(usage.costInputUsd, 0.0012)
        XCTAssertEqual(usage.costOutputUsd, 0.0034)
        XCTAssertEqual(usage.costCacheReadUsd, 0.0001)
        XCTAssertEqual(usage.costCacheWriteUsd, 0.0002)
        XCTAssertEqual(usage.costTotalUsd, 0.0049)

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionAssistantMessageUsageWithoutCostFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_assistant_message_usage_without_cost.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .assistantMessage(let payload) = event else {
            XCTFail("expected assistant_message session event")
            return
        }
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000303")
        XCTAssertEqual(payload.stopReason, "stop")
        XCTAssertEqual(payload.blocks.count, 1)
        guard case .text(let textBlock) = payload.blocks[0] else {
            XCTFail("expected assistant block to be text")
            return
        }
        XCTAssertEqual(textBlock.text, "The contract round-trips.")

        let usage = try XCTUnwrap(payload.usage)
        XCTAssertEqual(usage.inputTokens, 100)
        XCTAssertEqual(usage.outputTokens, 25)
        XCTAssertEqual(usage.cacheReadTokens, 0)
        XCTAssertEqual(usage.cacheWriteTokens, 0)
        XCTAssertEqual(usage.totalTokens, 125)
        XCTAssertNil(usage.reasoningTokens)
        XCTAssertNil(usage.contextTokens)
        XCTAssertNil(usage.costInputUsd)
        XCTAssertNil(usage.costOutputUsd)
        XCTAssertNil(usage.costCacheReadUsd)
        XCTAssertNil(usage.costCacheWriteUsd)
        XCTAssertNil(usage.costTotalUsd)

        let encoded = try encodeSessionEventJSON(event)
        for absent in [
            "reasoningTokens",
            "contextTokens",
            "costInputUsd",
            "costOutputUsd",
            "costCacheReadUsd",
            "costCacheWriteUsd",
            "costTotalUsd",
        ] {
            XCTAssertFalse(encoded.contains(absent), "absent optional field encoded: \(absent)")
        }

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionAssistantMessageWithoutUsageFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_assistant_message_without_usage.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .assistantMessage(let payload) = event else {
            XCTFail("expected assistant_message session event")
            return
        }
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000304")
        XCTAssertEqual(payload.stopReason, "stop")
        XCTAssertEqual(payload.blocks.count, 2)
        guard case .thinking(let thinkingBlock) = payload.blocks[0] else {
            XCTFail("expected first assistant block to be thinking")
            return
        }
        XCTAssertEqual(thinkingBlock.thinking, "Drafting the response.")
        guard case .text(let textBlock) = payload.blocks[1] else {
            XCTFail("expected second assistant block to be text")
            return
        }
        XCTAssertEqual(textBlock.text, "Done.")
        XCTAssertNil(payload.usage)

        let encoded = try encodeSessionEventJSON(event)
        XCTAssertFalse(encoded.contains("\"usage\""))
        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionToolCallStartedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_tool_call_started.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .toolCallStarted(let payload) = event else {
            XCTFail("expected tool_call_started session event")
            return
        }
        XCTAssertEqual(payload.toolCallId, "0190d8f0-0000-7000-8000-000000000401")
        XCTAssertEqual(payload.toolName, "read")
        XCTAssertEqual(
            payload.argumentsJson,
            #"{"path":"crates/tessik-contract/src/lib.rs"}"#
        )
        XCTAssertEqual(payload.origin.rawValue, "built_in")

        let arguments = try XCTUnwrap(
            try JSONSerialization.jsonObject(
                with: Data(payload.argumentsJson.utf8)
            ) as? [String: Any]
        )
        XCTAssertEqual(arguments["path"] as? String, "crates/tessik-contract/src/lib.rs")
        XCTAssertNil(arguments["truncated"])

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionToolCallStartedTruncatedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_tool_call_started_truncated.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .toolCallStarted(let payload) = event else {
            XCTFail("expected tool_call_started session event")
            return
        }
        XCTAssertEqual(payload.toolCallId, "0190d8f0-0000-7000-8000-000000000402")
        XCTAssertEqual(payload.toolName, "edit")
        XCTAssertEqual(payload.origin.rawValue, "built_in")
        XCTAssertTrue(
            payload.argumentsJson.contains("\"truncated\":true"),
            "argumentsJson must carry the typed truncation marker"
        )

        let marker = try decodeSessionTruncationMarker(payload.argumentsJson)
        XCTAssertTrue(marker.truncated)
        XCTAssertEqual(marker.limitBytes, 262_144)
        XCTAssertEqual(marker.originalBytes, 524_288)
        XCTAssertGreaterThan(marker.originalBytes, 262_144)

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionToolCallFinishedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_tool_call_finished.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .toolCallFinished(let payload) = event else {
            XCTFail("expected tool_call_finished session event")
            return
        }
        XCTAssertEqual(payload.toolCallId, "0190d8f0-0000-7000-8000-000000000401")
        XCTAssertEqual(payload.toolName, "read")
        XCTAssertFalse(payload.isError)
        XCTAssertFalse(payload.truncated)
        XCTAssertEqual(payload.resultJson, #"{"bytes":42,"path":"README.md"}"#)

        let result = try XCTUnwrap(
            try JSONSerialization.jsonObject(
                with: Data(payload.resultJson.utf8)
            ) as? [String: Any]
        )
        XCTAssertEqual(result["bytes"] as? Int, 42)
        XCTAssertEqual(result["path"] as? String, "README.md")
        XCTAssertNil(result["truncated"])
        XCTAssertThrowsError(try decodeSessionTruncationMarker(payload.resultJson))

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionToolCallFinishedTruncatedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_tool_call_finished_truncated.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .toolCallFinished(let payload) = event else {
            XCTFail("expected tool_call_finished session event")
            return
        }
        XCTAssertEqual(payload.toolCallId, "0190d8f0-0000-7000-8000-000000000403")
        XCTAssertEqual(payload.toolName, "bash")
        XCTAssertFalse(payload.isError)
        XCTAssertTrue(payload.truncated)
        XCTAssertTrue(
            payload.resultJson.contains("\"truncated\":true"),
            "resultJson must carry the typed truncation marker"
        )

        let marker = try decodeSessionTruncationMarker(payload.resultJson)
        XCTAssertTrue(marker.truncated)
        XCTAssertEqual(marker.limitBytes, 262_144)
        XCTAssertEqual(marker.originalBytes, 1_048_576)
        XCTAssertGreaterThan(marker.originalBytes, 262_144)

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionTurnFailedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_turn_failed.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .turnFailed(let payload) = event else {
            XCTFail("expected turn_failed session event")
            return
        }
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000501")
        XCTAssertEqual(payload.stopReason, "error")
        XCTAssertEqual(payload.errorStatus, 429)
        XCTAssertEqual(payload.errorId, 64)
        XCTAssertEqual(payload.retryable, true)
        XCTAssertEqual(payload.errorMessage, "provider rejected request for key [redacted]")

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionTurnFailedMinimalFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_turn_failed_minimal.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .turnFailed(let payload) = event else {
            XCTFail("expected turn_failed session event")
            return
        }
        XCTAssertNil(payload.messageId)
        XCTAssertEqual(payload.stopReason, "error")
        XCTAssertNil(payload.errorStatus)
        XCTAssertNil(payload.errorId)
        XCTAssertNil(payload.retryable)
        XCTAssertNil(payload.errorMessage)

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionContextCompactedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_context_compacted.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .contextCompacted(let payload) = event else {
            XCTFail("expected context_compacted session event")
            return
        }
        XCTAssertEqual(payload.reason, "context_threshold")
        XCTAssertEqual(payload.action, "compact")
        XCTAssertEqual(payload.tokensBefore, 240_000)
        XCTAssertEqual(payload.tokensAfter, 96_000)

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionContextCompactedMinimalFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_context_compacted_minimal.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .contextCompacted(let payload) = event else {
            XCTFail("expected context_compacted session event")
            return
        }
        XCTAssertNil(payload.reason)
        XCTAssertNil(payload.action)
        XCTAssertNil(payload.tokensBefore)
        XCTAssertNil(payload.tokensAfter)

        let encoded = try encodeSessionEventJSON(event)
        XCTAssertEqual(encoded, #"{"content":{},"type":"context_compacted"}"# + "\n")
        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionModelChangedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_model_changed.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .modelChanged(let payload) = event else {
            XCTFail("expected model_changed session event")
            return
        }
        XCTAssertEqual(payload.provider.rawValue, "deepseek")
        XCTAssertEqual(payload.modelId, "deepseek-v4-flash")
        XCTAssertNil(payload.thinkingLevel)

        let encoded = try encodeSessionEventJSON(event)
        XCTAssertFalse(encoded.contains("thinkingLevel"))

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionModelChangedThinkingFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_model_changed_thinking.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .modelChanged(let payload) = event else {
            XCTFail("expected model_changed session event")
            return
        }
        XCTAssertEqual(payload.provider.rawValue, "deepseek")
        XCTAssertEqual(payload.modelId, "deepseek-v4-flash")
        XCTAssertEqual(payload.thinkingLevel, .low)

        let encoded = try encodeSessionEventJSON(event)
        XCTAssertTrue(encoded.contains("\"thinkingLevel\":\"low\""))

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionNoticeFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_notice.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .notice(let payload) = event else {
            XCTFail("expected notice session event")
            return
        }
        XCTAssertEqual(payload.level.rawValue, "warning")
        XCTAssertEqual(payload.message, "Context compaction is approaching.")

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionAssistantDeltaFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_assistant_delta.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .assistantDelta(let payload) = event else {
            XCTFail("expected assistant_delta session event")
            return
        }
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000601")
        XCTAssertEqual(payload.delta, "The test ")

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionThinkingDeltaFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_thinking_delta.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .thinkingDelta(let payload) = event else {
            XCTFail("expected thinking_delta session event")
            return
        }
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000602")
        XCTAssertEqual(payload.delta, "Check the contract ")

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionSteeringUpdatedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_steering_updated.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .steeringUpdated(let payload) = event else {
            XCTFail("expected steering_updated session event")
            return
        }
        XCTAssertEqual(payload.queuedSteering, 0)
        XCTAssertEqual(payload.queuedFollowUp, 2)
        XCTAssertEqual(payload.liveSteered, 1)

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionStatusFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_status.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .sessionStatus(let payload) = event else {
            XCTFail("expected session_status session event")
            return
        }
        XCTAssertEqual(payload.state.rawValue, "busy")

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionProcessExitedFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_process_exited.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .processExited(let payload) = event else {
            XCTFail("expected process_exited session event")
            return
        }
        XCTAssertEqual(payload.exitCode, 7)

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionProcessExitedWithoutExitCodeFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_process_exited_without_exit_code.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .processExited(let payload) = event else {
            XCTFail("expected process_exited session event")
            return
        }
        XCTAssertNil(payload.exitCode)
        let encoded = try encodeSessionEventJSON(event)
        XCTAssertEqual(encoded, #"{"content":{},"type":"process_exited"}"# + "\n")
        XCTAssertFalse(encoded.contains("exitCode"))

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionSnapshotFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_snapshot.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .sessionSnapshot(let payload) = event else {
            XCTFail("expected session_snapshot session event")
            return
        }
        XCTAssertEqual(payload.state.rawValue, "busy")
        let activeMessage = try XCTUnwrap(payload.activeMessage)
        XCTAssertEqual(activeMessage.messageId, "0190d8f0-0000-7000-8000-000000000701")
        XCTAssertEqual(activeMessage.blocks.count, 1)
        guard case .text(let textBlock) = activeMessage.blocks[0] else {
            XCTFail("expected active message block to be text")
            return
        }
        XCTAssertEqual(textBlock.text, "Working on the task.")

        XCTAssertEqual(payload.pendingTools.count, 1)
        XCTAssertEqual(payload.pendingTools[0].toolCallId, "0190d8f0-0000-7000-8000-000000000702")
        XCTAssertEqual(payload.pendingTools[0].toolName, "bash")

        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionSnapshotIdleFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("session_snapshot_idle.json")
        let event = try decodeSessionEvent(fixtureText)

        guard case .sessionSnapshot(let payload) = event else {
            XCTFail("expected session_snapshot session event")
            return
        }
        XCTAssertEqual(payload.state.rawValue, "idle")
        XCTAssertNil(payload.activeMessage)
        XCTAssertTrue(payload.pendingTools.isEmpty)

        let encoded = try encodeSessionEventJSON(event)
        XCTAssertFalse(encoded.contains("activeMessage"))
        try assertSessionEventRoundTrip(event, equalsFixture: fixtureText)
    }

    func testSessionEventWireShapeUsesAdjacentTagsAndCamelCaseFields() throws {
        let userMessageText = try loadFixture("session_user_message.json")
        let userMessageObject = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(userMessageText.utf8)) as? [String: Any]
        )
        XCTAssertEqual(Array(userMessageObject.keys).sorted(), ["content", "type"])
        XCTAssertEqual(userMessageObject["type"] as? String, "user_message")
        let userContent = try XCTUnwrap(userMessageObject["content"] as? [String: Any])
        XCTAssertEqual(
            Array(userContent.keys).sorted(),
            ["messageId", "steering", "text"]
        )
        XCTAssertNil(userContent["message_id"])

        let assistantText = try loadFixture("session_assistant_message.json")
        let assistantObject = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(assistantText.utf8)) as? [String: Any]
        )
        let assistantContent = try XCTUnwrap(assistantObject["content"] as? [String: Any])
        XCTAssertNotNil(assistantContent["messageId"])
        XCTAssertNotNil(assistantContent["stopReason"])
        XCTAssertNil(assistantContent["message_id"])
        XCTAssertNil(assistantContent["stop_reason"])
        let blocks = try XCTUnwrap(assistantContent["blocks"] as? [[String: Any]])
        for block in blocks {
            XCTAssertEqual(Array(block.keys).sorted(), ["content", "type"])
        }
        let usage = try XCTUnwrap(assistantContent["usage"] as? [String: Any])
        XCTAssertNotNil(usage["inputTokens"])
        XCTAssertNotNil(usage["costTotalUsd"])
        XCTAssertNil(usage["input_tokens"])
    }

    func testSessionUsageOptionalFieldsAbsentVersusPresent() throws {
        let withoutCostText = try loadFixture("session_assistant_message_usage_without_cost.json")
        let withoutCostEvent = try decodeSessionEvent(withoutCostText)
        guard case .assistantMessage(let withoutCostPayload) = withoutCostEvent else {
            XCTFail("expected assistant_message")
            return
        }
        let withoutCostUsage = try XCTUnwrap(withoutCostPayload.usage)
        XCTAssertNil(withoutCostUsage.costTotalUsd)
        XCTAssertNil(withoutCostUsage.costInputUsd)
        XCTAssertNil(withoutCostUsage.reasoningTokens)
        XCTAssertNil(withoutCostUsage.contextTokens)
        XCTAssertEqual(withoutCostUsage.cacheReadTokens, 0)
        XCTAssertEqual(withoutCostUsage.cacheWriteTokens, 0)

        let explicitZeroCostJSON = """
        {"content":{"blocks":[{"content":{"text":"Zero"},"type":"text"}],"messageId":"0190d8f0-0000-7000-8000-000000000305","stopReason":"stop","usage":{"cacheReadTokens":0,"cacheWriteTokens":0,"costCacheReadUsd":0.0,"costCacheWriteUsd":0.0,"costInputUsd":0.0,"costOutputUsd":0.0,"costTotalUsd":0.0,"inputTokens":10,"outputTokens":5,"totalTokens":15}},"type":"assistant_message"}
        """
        let explicitZeroEvent = try decodeSessionEvent(explicitZeroCostJSON)
        guard case .assistantMessage(let explicitZeroPayload) = explicitZeroEvent else {
            XCTFail("expected assistant_message")
            return
        }
        let explicitZeroUsage = try XCTUnwrap(explicitZeroPayload.usage)
        XCTAssertNotNil(explicitZeroUsage.costTotalUsd)
        XCTAssertEqual(explicitZeroUsage.costTotalUsd ?? -1, 0.0)
        XCTAssertEqual(explicitZeroUsage.costInputUsd ?? -1, 0.0)
        XCTAssertEqual(explicitZeroUsage.costOutputUsd ?? -1, 0.0)
        XCTAssertEqual(explicitZeroUsage.costCacheReadUsd ?? -1, 0.0)
        XCTAssertEqual(explicitZeroUsage.costCacheWriteUsd ?? -1, 0.0)

        let withoutUsageText = try loadFixture("session_assistant_message_without_usage.json")
        let withoutUsageEvent = try decodeSessionEvent(withoutUsageText)
        guard case .assistantMessage(let withoutUsagePayload) = withoutUsageEvent else {
            XCTFail("expected assistant_message")
            return
        }
        XCTAssertNil(withoutUsagePayload.usage)

        let minimalCompactedText = try loadFixture("session_context_compacted_minimal.json")
        let minimalCompactedEvent = try decodeSessionEvent(minimalCompactedText)
        guard case .contextCompacted(let minimalCompacted) = minimalCompactedEvent else {
            XCTFail("expected context_compacted")
            return
        }
        XCTAssertNil(minimalCompacted.tokensBefore)
        XCTAssertNil(minimalCompacted.tokensAfter)
    }

    func testSessionTruncationMarkerWireContract() throws {
        let startedText = try loadFixture("session_tool_call_started_truncated.json")
        let startedEvent = try decodeSessionEvent(startedText)
        guard case .toolCallStarted(let started) = startedEvent else {
            XCTFail("expected tool_call_started")
            return
        }
        let startedObject = try XCTUnwrap(
            try JSONSerialization.jsonObject(
                with: Data(started.argumentsJson.utf8)
            ) as? [String: Any]
        )
        XCTAssertEqual(Array(startedObject.keys).sorted(), ["limitBytes", "originalBytes", "truncated"])
        XCTAssertEqual(startedObject["truncated"] as? Bool, true)
        XCTAssertEqual(startedObject["limitBytes"] as? Int, 262_144)
        let startedOriginal = try XCTUnwrap(startedObject["originalBytes"] as? Int)
        XCTAssertGreaterThan(startedOriginal, 262_144)

        let finishedText = try loadFixture("session_tool_call_finished_truncated.json")
        let finishedEvent = try decodeSessionEvent(finishedText)
        guard case .toolCallFinished(let finished) = finishedEvent else {
            XCTFail("expected tool_call_finished")
            return
        }
        XCTAssertTrue(finished.truncated)
        let finishedObject = try XCTUnwrap(
            try JSONSerialization.jsonObject(
                with: Data(finished.resultJson.utf8)
            ) as? [String: Any]
        )
        XCTAssertEqual(Array(finishedObject.keys).sorted(), ["limitBytes", "originalBytes", "truncated"])
        XCTAssertEqual(finishedObject["truncated"] as? Bool, true)
        XCTAssertEqual(finishedObject["limitBytes"] as? Int, 262_144)
        let finishedOriginal = try XCTUnwrap(finishedObject["originalBytes"] as? Int)
        XCTAssertGreaterThan(finishedOriginal, 262_144)

        let untruncatedText = try loadFixture("session_tool_call_finished.json")
        let untruncatedEvent = try decodeSessionEvent(untruncatedText)
        guard case .toolCallFinished(let untruncated) = untruncatedEvent else {
            XCTFail("expected tool_call_finished")
            return
        }
        XCTAssertFalse(untruncated.truncated)
    }

    func testSessionEnumWireRawValuesRoundTrip() throws {
        let providerCases: [(Provider, String)] = [
            (.deepseek, "deepseek"),
            (.zai, "zai"),
            (.localJev, "local_jev"),
        ]
        for (expected, raw) in providerCases {
            let decoded = try decodeProvider("\"\(raw)\"")
            XCTAssertEqual(decoded.rawValue, raw)
            XCTAssertEqual(try encodeProviderJSON(decoded), "\"\(raw)\"\n")
            XCTAssertEqual(try decodeProvider(try encodeProvider(expected)).rawValue, raw)
        }
        XCTAssertThrowsError(try decodeProvider("\"anthropic\""))

        let toolOriginCases: [(ToolOrigin, String)] = [
            (.builtIn, "built_in"),
            (.host, "host"),
        ]
        for (expected, raw) in toolOriginCases {
            let decoded = try decodeToolOrigin("\"\(raw)\"")
            XCTAssertEqual(decoded.rawValue, raw)
            XCTAssertEqual(try encodeToolOriginJSON(decoded), "\"\(raw)\"\n")
            XCTAssertEqual(try decodeToolOrigin(try encodeToolOrigin(expected)).rawValue, raw)
        }
        XCTAssertThrowsError(try decodeToolOrigin("\"external\""))

        let noticeLevelCases: [(NoticeLevel, String)] = [
            (.info, "info"),
            (.warning, "warning"),
            (.error, "error"),
        ]
        for (expected, raw) in noticeLevelCases {
            let decoded = try decodeNoticeLevel("\"\(raw)\"")
            XCTAssertEqual(decoded.rawValue, raw)
            XCTAssertEqual(try encodeNoticeLevelJSON(decoded), "\"\(raw)\"\n")
            XCTAssertEqual(try decodeNoticeLevel(try encodeNoticeLevel(expected)).rawValue, raw)
        }
        XCTAssertThrowsError(try decodeNoticeLevel("\"fatal\""))

        let statusCases: [(SessionStatusState, String)] = [
            (.idle, "idle"),
            (.busy, "busy"),
            (.compacting, "compacting"),
            (.exited, "exited"),
        ]
        for (expected, raw) in statusCases {
            let decoded = try decodeSessionStatusState("\"\(raw)\"")
            XCTAssertEqual(decoded.rawValue, raw)
            XCTAssertEqual(try encodeSessionStatusStateJSON(decoded), "\"\(raw)\"\n")
            XCTAssertEqual(
                try decodeSessionStatusState(try encodeSessionStatusState(expected)).rawValue,
                raw
            )
        }
        XCTAssertThrowsError(try decodeSessionStatusState("\"stopped\""))
    }

    func testSessionEventUnknownTagRejected() {
        XCTAssertThrowsError(
            try decodeSessionEvent(#"{"type":"future_session_event","content":{}}"#)
        )
        XCTAssertThrowsError(
            try decodeSessionEvent(#"{"type":"user_message"}"#)
        )
        XCTAssertThrowsError(try decodeSessionEvent("{}"))
        XCTAssertThrowsError(
            try decodeSessionEvent(#"{"type":1,"content":{}}"#)
        )
        XCTAssertThrowsError(
            try decodeSessionEvent(#"{"type":"user_message","content":{"messageId":"m","text":"t"}}"#)
        )
        XCTAssertThrowsError(
            try decodeSessionEvent(#"{"type":"assistant_message","content":{"blocks":[{"type":"future_block","content":{}}],"messageId":"m","stopReason":"stop"}}"#)
        )
        XCTAssertThrowsError(
            try decodeSessionEvent(#"{"type":"entry","content":{}}"#)
        )
    }

    func testSessionEventUnknownFieldsIgnored() throws {
        let basicMutate: (inout [String: Any]) throws -> Void = { root in
            root["futureSessionEventField"] = ["ignored": true]
            var content = try XCTUnwrap(root["content"] as? [String: Any])
            content["futureSessionContentField"] = "ignored"
            root["content"] = content
        }

        let fixtures = [
            "session_user_message.json",
            "session_assistant_message.json",
            "session_assistant_message_usage_without_cost.json",
            "session_assistant_message_without_usage.json",
            "session_tool_call_started.json",
            "session_tool_call_started_truncated.json",
            "session_tool_call_finished.json",
            "session_tool_call_finished_truncated.json",
            "session_turn_failed.json",
            "session_turn_failed_minimal.json",
            "session_context_compacted.json",
            "session_context_compacted_minimal.json",
            "session_model_changed.json",
            "session_model_changed_thinking.json",
            "session_notice.json",
            "session_assistant_delta.json",
            "session_thinking_delta.json",
            "session_steering_updated.json",
            "session_status.json",
            "session_process_exited.json",
            "session_process_exited_without_exit_code.json",
            "session_snapshot.json",
            "session_snapshot_idle.json",
        ]
        for fixture in fixtures {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeSessionEvent($0) },
                encode: { try encodeSessionEventJSON($0) },
                mutate: basicMutate
            )
        }

        try assertUnknownFieldsIgnored(
            fixture: "session_assistant_message.json",
            decode: { try decodeSessionEvent($0) },
            encode: { try encodeSessionEventJSON($0) }
        ) { root in
            var content = try XCTUnwrap(root["content"] as? [String: Any])
            var blocks = try XCTUnwrap(content["blocks"] as? [[String: Any]])
            var textBlock = try XCTUnwrap(blocks.first)
            textBlock["futureBlockField"] = true
            var blockContent = try XCTUnwrap(textBlock["content"] as? [String: Any])
            blockContent["futureTextBlockField"] = "ignored"
            textBlock["content"] = blockContent
            blocks[0] = textBlock
            content["blocks"] = blocks
            var usage = try XCTUnwrap(content["usage"] as? [String: Any])
            usage["futureUsageField"] = 123
            content["usage"] = usage
            root["content"] = content
        }

        try assertUnknownFieldsIgnored(
            fixture: "session_snapshot.json",
            decode: { try decodeSessionEvent($0) },
            encode: { try encodeSessionEventJSON($0) }
        ) { root in
            var content = try XCTUnwrap(root["content"] as? [String: Any])
            var activeMessage = try XCTUnwrap(content["activeMessage"] as? [String: Any])
            activeMessage["futureActiveMessageField"] = "ignored"
            content["activeMessage"] = activeMessage
            var pendingTools = try XCTUnwrap(content["pendingTools"] as? [[String: Any]])
            var pendingTool = try XCTUnwrap(pendingTools.first)
            pendingTool["futurePendingToolField"] = true
            pendingTools[0] = pendingTool
            content["pendingTools"] = pendingTools
            root["content"] = content
        }
    }

    func testCutoffWireValuesMatchDocumentedValues() throws {
        let kinds: [(CutoffKind, String)] = [
            (.authMissing, "auth_missing"),
            (.authRejected, "auth_rejected"),
            (.rateLimited, "rate_limited"),
            (.contextOverflow, "context_overflow"),
            (.networkTransient, "network_transient"),
            (.unknown, "unknown"),
        ]
        for (kind, wire) in kinds {
            XCTAssertEqual(kind.rawValue, wire)
            XCTAssertEqual(try encodeCutoffKindJSON(kind), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeCutoffKind("\"\(wire)\""), kind)
        }
        XCTAssertNil(CutoffKind(rawValue: "future_kind"))

        let statuses: [(TurnCutoffStatus, String)] = [
            (.open, "open"),
            (.resolved, "resolved"),
            (.dismissed, "dismissed"),
        ]
        for (status, wire) in statuses {
            XCTAssertEqual(status.rawValue, wire)
            XCTAssertEqual(try encodeTurnCutoffStatusJSON(status), "\"\(wire)\"\n")
            XCTAssertEqual(try decodeTurnCutoffStatus("\"\(wire)\""), status)
        }
        XCTAssertNil(TurnCutoffStatus(rawValue: "future_status"))
    }

    func testTurnCutoffFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("turn_cutoff.json")
        let cutoff = try decodeTurnCutoff(fixtureText)

        XCTAssertEqual(cutoff.id, "0190d8f0-0000-7000-8000-000000000901")
        XCTAssertEqual(cutoff.sessionId, "0190d8f0-0000-7000-8000-000000000902")
        XCTAssertEqual(cutoff.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(cutoff.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertNil(cutoff.droneId)
        XCTAssertEqual(cutoff.kind, .rateLimited)
        XCTAssertEqual(cutoff.stopReason, "error")
        XCTAssertEqual(cutoff.errorStatus, 429)
        XCTAssertEqual(cutoff.errorId, 524288)
        XCTAssertEqual(cutoff.retryable, true)
        XCTAssertEqual(cutoff.failedMessageId, "0190d8f0-0000-7000-8000-000000000911")
        XCTAssertEqual(cutoff.cardId, "0190d8f0-0000-7000-8000-000000000913")
        XCTAssertEqual(cutoff.status, .open)
        XCTAssertEqual(cutoff.createdAt, "2026-12-16T16:56:00.000Z")
        XCTAssertNil(cutoff.resolvedAt)

        assertFixtureBytes(try encodeTurnCutoffJSON(cutoff), equalsFixture: fixtureText)
    }

    func testTurnCutoffOpenedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("turn_cutoff_opened_event.json")
        let event = try decodeTurnCutoffOpenedEvent(fixtureText)

        XCTAssertEqual(event.seq, 8)
        XCTAssertEqual(event.type, "turn_cutoff_opened")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:56:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.droneId, "0190d8f0-0000-7000-8000-000000000005")
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000902")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000913")
        XCTAssertEqual(event.payload.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
        XCTAssertEqual(event.payload.sessionId, "0190d8f0-0000-7000-8000-000000000902")
        XCTAssertEqual(event.payload.kind, .rateLimited)
        XCTAssertEqual(event.payload.status, .open)
        XCTAssertEqual(event.payload.stopReason, "error")
        XCTAssertEqual(event.payload.errorStatus, 429)
        XCTAssertEqual(event.payload.errorId, 524288)
        XCTAssertEqual(event.payload.retryable, true)
        XCTAssertEqual(event.payload.failedMessageId, "0190d8f0-0000-7000-8000-000000000911")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000913")

        assertFixtureBytes(try encodeTurnCutoffOpenedEventJSON(event), equalsFixture: fixtureText)
    }

    func testTurnCutoffResolvedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("turn_cutoff_resolved_event.json")
        let event = try decodeTurnCutoffResolvedEvent(fixtureText)

        XCTAssertEqual(event.seq, 9)
        XCTAssertEqual(event.type, "turn_cutoff_resolved")
        XCTAssertEqual(event.payload.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
        XCTAssertEqual(event.payload.sessionId, "0190d8f0-0000-7000-8000-000000000902")
        XCTAssertEqual(event.payload.kind, .rateLimited)
        XCTAssertEqual(event.payload.status, .resolved)

        assertFixtureBytes(try encodeTurnCutoffResolvedEventJSON(event), equalsFixture: fixtureText)
    }

    func testTurnCutoffDismissedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("turn_cutoff_dismissed_event.json")
        let event = try decodeTurnCutoffDismissedEvent(fixtureText)

        XCTAssertEqual(event.seq, 10)
        XCTAssertEqual(event.type, "turn_cutoff_dismissed")
        XCTAssertEqual(event.payload.cutoffId, "0190d8f0-0000-7000-8000-000000000901")
        XCTAssertEqual(event.payload.sessionId, "0190d8f0-0000-7000-8000-000000000902")
        XCTAssertEqual(event.payload.kind, .rateLimited)
        XCTAssertEqual(event.payload.status, .dismissed)

        assertFixtureBytes(try encodeTurnCutoffDismissedEventJSON(event), equalsFixture: fixtureText)
    }

    func testTurnCutoffWireTypesIgnoreUnknownFields() throws {
        try assertUnknownFieldsIgnored(
            fixture: "turn_cutoff.json",
            decode: { try decodeTurnCutoff($0) },
            encode: { try encodeTurnCutoffJSON($0) }
        ) { root in
            root["futureCutoffField"] = true
        }

        try assertUnknownFieldsIgnored(
            fixture: "turn_cutoff_opened_event.json",
            decode: { try decodeTurnCutoffOpenedEvent($0) },
            encode: { try encodeTurnCutoffOpenedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = "ignored"
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "turn_cutoff_resolved_event.json",
            decode: { try decodeTurnCutoffResolvedEvent($0) },
            encode: { try encodeTurnCutoffResolvedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "turn_cutoff_dismissed_event.json",
            decode: { try decodeTurnCutoffDismissedEvent($0) },
            encode: { try encodeTurnCutoffDismissedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }
    }

    func testSessionSnapshotExposesDerivedPauseState() throws {
        let cutoff = try decodeTurnCutoff(try loadFixture("turn_cutoff.json"))
        let paused = SessionSnapshot(
            id: "0190d8f0-0000-7000-8000-000000000902",
            kind: .drone,
            paused: true,
            openCutoff: cutoff
        )
        let encodedPaused = try encodeSessionSnapshotJSON(paused)
        let decodedPaused = try decodeSessionSnapshot(encodedPaused)
        XCTAssertEqual(decodedPaused.id, paused.id)
        XCTAssertEqual(decodedPaused.kind, .drone)
        XCTAssertTrue(decodedPaused.paused)
        XCTAssertEqual(decodedPaused.openCutoff?.id, cutoff.id)
        XCTAssertEqual(decodedPaused.openCutoff?.kind, .rateLimited)

        let idle = SessionSnapshot(
            id: "0190d8f0-0000-7000-8000-000000000903",
            kind: .mind,
            paused: false,
            openCutoff: nil
        )
        let encodedIdle = try encodeSessionSnapshotJSON(idle)
        XCTAssertTrue(encodedIdle.contains("\"openCutoff\":null"))
        let decodedIdle = try decodeSessionSnapshot(encodedIdle)
        XCTAssertEqual(decodedIdle.kind, .mind)
        XCTAssertFalse(decodedIdle.paused)
        XCTAssertNil(decodedIdle.openCutoff)
    }

    func testUsageRecordedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("usage_recorded_event.json")
        let event = try decodeUsageRecordedEvent(fixtureText)

        XCTAssertEqual(event.seq, 1)
        XCTAssertEqual(event.type, "usage_recorded")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:54:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.taskId, "0190d8f0-0000-7000-8000-000000000004")
        XCTAssertEqual(event.refs.droneId, "0190d8f0-0000-7000-8000-000000000005")
        XCTAssertNil(event.refs.cardId)
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000902")

        let payload = event.payload
        XCTAssertEqual(payload.usageId, "0190d8f0-0000-7000-8000-000000000501")
        XCTAssertEqual(payload.role, .drone)
        XCTAssertEqual(payload.provider, .deepseek)
        XCTAssertEqual(payload.modelId, "deepseek-v4-flash")
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000302")
        XCTAssertEqual(payload.inputTokens, 1200)
        XCTAssertEqual(payload.outputTokens, 340)
        XCTAssertEqual(payload.cacheReadTokens, 100)
        XCTAssertEqual(payload.cacheWriteTokens, 50)
        XCTAssertEqual(payload.totalTokens, 1690)
        XCTAssertEqual(payload.reasoningTokens, 80)
        XCTAssertEqual(payload.contextTokens, 2048)
        XCTAssertEqual(payload.costInputUsd ?? -1, 0.0012)
        XCTAssertEqual(payload.costOutputUsd ?? -1, 0.0034)
        XCTAssertEqual(payload.costCacheReadUsd ?? -1, 0.0001)
        XCTAssertEqual(payload.costCacheWriteUsd ?? -1, 0.0002)
        XCTAssertEqual(payload.costTotalUsd ?? -1, 0.0049)

        assertFixtureBytes(try encodeUsageRecordedEventJSON(event), equalsFixture: fixtureText)
    }

    func testUsageRecordedAbsentOptionalEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("usage_recorded_event_absent_optional.json")
        let event = try decodeUsageRecordedEvent(fixtureText)

        XCTAssertEqual(event.seq, 2)
        XCTAssertEqual(event.type, "usage_recorded")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-16T16:54:30.000Z")
        XCTAssertNil(event.refs.projectId)
        XCTAssertNil(event.refs.taskId)
        XCTAssertNil(event.refs.droneId)
        XCTAssertNil(event.refs.cardId)
        XCTAssertEqual(event.refs.sessionId, "0190d8f0-0000-7000-8000-000000000903")

        let payload = event.payload
        XCTAssertEqual(payload.usageId, "0190d8f0-0000-7000-8000-000000000502")
        XCTAssertEqual(payload.role, .mind)
        XCTAssertEqual(payload.provider, .deepseek)
        XCTAssertEqual(payload.modelId, "deepseek-v4-flash")
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000303")
        XCTAssertEqual(payload.inputTokens, 100)
        XCTAssertEqual(payload.outputTokens, 25)
        XCTAssertEqual(payload.cacheReadTokens, 0)
        XCTAssertEqual(payload.cacheWriteTokens, 0)
        XCTAssertEqual(payload.totalTokens, 125)
        XCTAssertNil(payload.reasoningTokens)
        XCTAssertNil(payload.contextTokens)
        XCTAssertNil(payload.costInputUsd)
        XCTAssertNil(payload.costOutputUsd)
        XCTAssertNil(payload.costCacheReadUsd)
        XCTAssertNil(payload.costCacheWriteUsd)
        XCTAssertNil(payload.costTotalUsd)

        let encoded = try encodeUsageRecordedEventJSON(event)
        for absent in [
            "reasoningTokens",
            "contextTokens",
            "costInputUsd",
            "costOutputUsd",
            "costCacheReadUsd",
            "costCacheWriteUsd",
            "costTotalUsd",
        ] {
            XCTAssertFalse(encoded.contains(absent), "absent optional field encoded: \(absent)")
        }
        XCTAssertTrue(encoded.contains("\"cacheReadTokens\":0"))
        XCTAssertTrue(encoded.contains("\"cacheWriteTokens\":0"))
        XCTAssertFalse(fixtureText.contains("cost"))

        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testUsageRecordedExplicitZeroCostStaysDistinctFromAbsent() throws {
        let wire = """
        {"actor":{"kind":"host"},"createdAt":"2026-12-16T16:55:00.000Z","payload":{"cacheReadTokens":0,"cacheWriteTokens":0,"costTotalUsd":0.0,"inputTokens":0,"messageId":"0190d8f0-0000-7000-8000-000000000304","modelId":"deepseek-v4-flash","outputTokens":0,"provider":"deepseek","role":"mind","totalTokens":0,"usageId":"0190d8f0-0000-7000-8000-000000000503"},"refs":{"cardId":null,"droneId":null,"projectId":null,"sessionId":null,"taskId":null},"seq":3,"type":"usage_recorded"}
        """
        let event = try decodeUsageRecordedEvent(wire)
        let payload = event.payload
        XCTAssertNotNil(payload.costTotalUsd)
        XCTAssertEqual(payload.costTotalUsd ?? -1, 0.0)
        XCTAssertNil(payload.costInputUsd)
        XCTAssertEqual(payload.inputTokens, 0)

        let encoded = try encodeUsageRecordedEventJSON(event)
        XCTAssertTrue(encoded.contains("\"costTotalUsd\":0"))
        XCTAssertFalse(encoded.contains("costInputUsd"))
    }

    func testUsageRecordedEventUnknownFieldsIgnored() throws {
        try assertUnknownFieldsIgnored(
            fixture: "usage_recorded_event.json",
            decode: { try decodeUsageRecordedEvent($0) },
            encode: { try encodeUsageRecordedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var actor = try XCTUnwrap(root["actor"] as? [String: Any])
            actor["futureActorField"] = "ignored"
            root["actor"] = actor
            var refs = try XCTUnwrap(root["refs"] as? [String: Any])
            refs["futureRefId"] = "ignored"
            root["refs"] = refs
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }

        try assertUnknownFieldsIgnored(
            fixture: "usage_recorded_event_absent_optional.json",
            decode: { try decodeUsageRecordedEvent($0) },
            encode: { try encodeUsageRecordedEventJSON($0) }
        ) { root in
            root["futureEventField"] = true
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["futurePayloadField"] = true
            root["payload"] = payload
        }
    }

    // MARK: - TES-92 repository contract slice

    func testRepositoryFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repository.json")
        let repository = try decodeRepository(fixtureText)

        XCTAssertEqual(repository.id, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(repository.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(repository.name, "acme-app")
        XCTAssertEqual(repository.kind, .local)
        XCTAssertNil(repository.githubSlug)
        XCTAssertNil(repository.githubRemoteUrl)
        XCTAssertEqual(repository.localPath, "/home/citizen/projects/acme-app")
        XCTAssertEqual(repository.integrationBranch, "working")
        XCTAssertNil(repository.releaseBranch)
        XCTAssertEqual(repository.checks.count, 1)
        XCTAssertEqual(repository.checks.first?.name, "unit")
        XCTAssertEqual(repository.checks.first?.command, "cargo test -p acme-core")
        XCTAssertEqual(repository.githubRequiredChecks, [])
        XCTAssertEqual(
            repository.riskyPaths,
            [".github/workflows/**", "**/migrations/**"]
        )

        let encoded = try encodeRepositoryJSON(repository)
        XCTAssertFalse(encoded.contains("githubSlug"))
        XCTAssertFalse(encoded.contains("githubRemoteUrl"))
        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testRepositoryDetailFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repository_detail.json")
        let detail = try decodeRepositoryDetail(fixtureText)

        XCTAssertEqual(detail.id, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(detail.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(detail.name, "acme-app")
        XCTAssertEqual(detail.kind, .local)
        XCTAssertNil(detail.githubSlug)
        XCTAssertNil(detail.githubRemoteUrl)
        XCTAssertEqual(detail.localPath, "/home/citizen/projects/acme-app")
        XCTAssertEqual(detail.integrationBranch, "working")
        XCTAssertNil(detail.releaseBranch)
        XCTAssertEqual(detail.checks.count, 1)
        XCTAssertEqual(detail.githubRequiredChecks, [])
        XCTAssertEqual(
            detail.riskyPaths,
            [".github/workflows/**", "**/migrations/**"]
        )

        assertFixtureBytes(try encodeRepositoryDetailJSON(detail), equalsFixture: fixtureText)
    }

    func testRepositoriesResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repositories_response.json")
        let response = try decodeRepositoriesResponse(fixtureText)

        XCTAssertEqual(response.repositories.count, 2)
        let local = response.repositories[0]
        XCTAssertEqual(local.id, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(local.kind, .local)
        XCTAssertEqual(local.localPath, "/home/citizen/projects/acme-app")
        XCTAssertNil(local.releaseBranch)

        let github = response.repositories[1]
        XCTAssertEqual(github.id, "0190d8f0-0000-7000-8000-000000000311")
        XCTAssertEqual(github.name, "acme-app-github")
        XCTAssertEqual(github.kind, .github)
        XCTAssertEqual(github.githubSlug, "acme/acme-app")
        XCTAssertEqual(
            github.githubRemoteUrl,
            "https://github.com/acme/acme-app.git"
        )
        XCTAssertNil(github.localPath)
        XCTAssertEqual(github.integrationBranch, "working")
        XCTAssertEqual(github.releaseBranch, "main")
        XCTAssertEqual(github.githubRequiredChecks, ["CI / build"])
        XCTAssertEqual(github.riskyPaths, [".github/workflows/**"])

        assertFixtureBytes(
            try encodeRepositoriesResponseJSON(response),
            equalsFixture: fixtureText
        )
    }

    func testRepositoryKindWireValues() {
        XCTAssertEqual(RepositoryKind.local.rawValue, "local")
        XCTAssertEqual(RepositoryKind.github.rawValue, "github")
        XCTAssertEqual(RepositoryKind(rawValue: "local"), .local)
        XCTAssertEqual(RepositoryKind(rawValue: "github"), .github)
        XCTAssertNil(RepositoryKind(rawValue: "remote"))
    }

    func testRepositorySummaryOmitsLocalPathAndAbsentGithubFields() throws {
        let summary = RepositorySummary(
            id: "0190d8f0-0000-7000-8000-000000000310",
            projectId: "0190d8f0-0000-7000-8000-000000000003",
            name: "acme-app",
            kind: .local,
            githubSlug: nil,
            githubRemoteUrl: nil,
            integrationBranch: "working",
            releaseBranch: nil,
            checks: [RepoCheck(name: "unit", command: "cargo test -p acme-core")],
            githubRequiredChecks: [],
            riskyPaths: [".github/workflows/**"]
        )
        let encoded = try encodeRepositorySummaryJSON(summary)
        XCTAssertFalse(encoded.contains("localPath"))
        XCTAssertFalse(encoded.contains("githubSlug"))
        XCTAssertFalse(encoded.contains("githubRemoteUrl"))
        XCTAssertTrue(encoded.contains("\"releaseBranch\":null"))
    }

    func testCreateRepositoryCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("create_repository_command.json")
        let request = try decodeCommandRequest(fixtureText)

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        guard case .createRepository(let payload) = request.command else {
            XCTFail("expected create_repository command")
            return
        }
        XCTAssertEqual(payload.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(payload.name, "acme-app")
        XCTAssertEqual(payload.kind, .local)
        XCTAssertNil(payload.githubSlug)
        XCTAssertNil(payload.githubRemoteUrl)
        XCTAssertEqual(payload.localPath, "/home/citizen/projects/acme-app")
        XCTAssertEqual(payload.integrationBranch, "working")
        XCTAssertNil(payload.releaseBranch)
        XCTAssertEqual(payload.checks?.count, 1)
        XCTAssertEqual(payload.checks?.first?.name, "unit")
        XCTAssertEqual(payload.checks?.first?.command, "cargo test -p acme-core")
        XCTAssertEqual(payload.githubRequiredChecks ?? [], [])
        XCTAssertEqual(
            payload.riskyPaths,
            [".github/workflows/**", "**/migrations/**"]
        )

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testUpdateRepositoryCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("update_repository_command.json")
        let request = try decodeCommandRequest(fixtureText)

        guard case .updateRepository(let payload) = request.command else {
            XCTFail("expected update_repository command")
            return
        }
        XCTAssertEqual(payload.repoId, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(payload.name, "acme-app-renamed")
        XCTAssertEqual(payload.integrationBranch, "main")
        XCTAssertNil(payload.releaseBranch)
        XCTAssertEqual(payload.checks.count, 1)
        XCTAssertEqual(payload.githubRequiredChecks, [])
        XCTAssertEqual(
            payload.riskyPaths,
            [".github/workflows/**", "**/migrations/**"]
        )

        let encoded = try encodeCommandRequestJSON(request)
        XCTAssertTrue(encoded.contains("\"releaseBranch\":null"))
        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testRemoveRepositoryCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("remove_repository_command.json")
        let request = try decodeCommandRequest(fixtureText)

        guard case .removeRepository(let payload) = request.command else {
            XCTFail("expected remove_repository command")
            return
        }
        XCTAssertEqual(payload.repoId, "0190d8f0-0000-7000-8000-000000000310")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testSetProjectDefaultRepoCommandFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("set_project_default_repo_command.json")
        let request = try decodeCommandRequest(fixtureText)

        guard case .setProjectDefaultRepo(let payload) = request.command else {
            XCTFail("expected set_project_default_repo command")
            return
        }
        XCTAssertEqual(payload.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(payload.repoId, "0190d8f0-0000-7000-8000-000000000310")

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)

        let clear = SetProjectDefaultRepo(
            projectId: "0190d8f0-0000-7000-8000-000000000003",
            repoId: nil
        )
        let encodedClear = try encodeCommandRequestJSON(
            CommandRequest(commandId: "0190d8f0-0000-7000-8000-000000000000", command: .setProjectDefaultRepo(clear))
        )
        XCTAssertFalse(encodedClear.contains("repoId"))
    }

    func testRepositoryCreatedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repository_created_response.json")
        let response = try decodeCommandResponse(fixtureText)

        guard case .repositoryCreated(let repository) = response.result else {
            XCTFail("expected repository_created result")
            return
        }
        XCTAssertEqual(repository.id, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(repository.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(repository.name, "acme-app")
        XCTAssertEqual(repository.kind, .local)
        XCTAssertEqual(repository.localPath, "/home/citizen/projects/acme-app")
        XCTAssertEqual(repository.integrationBranch, "working")
        XCTAssertNil(repository.releaseBranch)

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testRepositoryUpdatedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repository_updated_response.json")
        let response = try decodeCommandResponse(fixtureText)

        guard case .repositoryUpdated(let repository) = response.result else {
            XCTFail("expected repository_updated result")
            return
        }
        XCTAssertEqual(repository.id, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(repository.name, "acme-app-renamed")
        XCTAssertEqual(repository.integrationBranch, "main")
        XCTAssertNil(repository.releaseBranch)

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testRepositoryRemovedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repository_removed_response.json")
        let response = try decodeCommandResponse(fixtureText)

        guard case .repositoryRemoved(let repository) = response.result else {
            XCTFail("expected repository_removed result")
            return
        }
        XCTAssertEqual(repository.id, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(repository.name, "acme-app")

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProjectDefaultRepoChangedResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_default_repo_changed_response.json")
        let response = try decodeCommandResponse(fixtureText)

        guard case .projectDefaultRepoChanged(let project) = response.result else {
            XCTFail("expected project_default_repo_changed result")
            return
        }
        XCTAssertEqual(project.id, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(project.key, "ACME")
        XCTAssertEqual(project.defaultRepoId, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(project.updatedAt, "2026-12-30T09:20:00.000Z")

        assertFixtureBytes(try encodeCommandResponseJSON(response), equalsFixture: fixtureText)
    }

    func testProjectDefaultRepoChangedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("project_default_repo_changed_event.json")
        let event = try decodeProjectDefaultRepoChangedEvent(fixtureText)

        XCTAssertEqual(event.seq, 11)
        XCTAssertEqual(event.type, "project_default_repo_changed")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-30T09:20:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertNil(event.refs.repoId)
        XCTAssertEqual(event.payload.key, "ACME")
        XCTAssertEqual(event.payload.defaultRepoId, "0190d8f0-0000-7000-8000-000000000310")

        assertFixtureBytes(
            try encodeProjectDefaultRepoChangedEventJSON(event),
            equalsFixture: fixtureText
        )
    }

    func testRepositoryCreatedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repository_created_event.json")
        let event = try decodeRepositoryCreatedEvent(fixtureText)

        XCTAssertEqual(event.seq, 12)
        XCTAssertEqual(event.type, "repository_created")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.createdAt, "2026-12-30T09:00:00.000Z")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.repoId, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(event.payload.name, "acme-app")
        XCTAssertEqual(event.payload.kind, .local)
        XCTAssertEqual(event.payload.integrationBranch, "working")
        XCTAssertNil(event.payload.releaseBranch)

        let encoded = try encodeRepositoryCreatedEventJSON(event)
        XCTAssertFalse(encoded.contains("releaseBranch"))
        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testRepositoryUpdatedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repository_updated_event.json")
        let event = try decodeRepositoryUpdatedEvent(fixtureText)

        XCTAssertEqual(event.seq, 13)
        XCTAssertEqual(event.type, "repository_updated")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.repoId, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(event.payload.name, "acme-app-renamed")
        XCTAssertEqual(event.payload.integrationBranch, "main")
        XCTAssertNil(event.payload.releaseBranch)

        let encoded = try encodeRepositoryUpdatedEventJSON(event)
        XCTAssertFalse(encoded.contains("releaseBranch"))
        assertFixtureBytes(encoded, equalsFixture: fixtureText)
    }

    func testRepositoryRemovedEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("repository_removed_event.json")
        let event = try decodeRepositoryRemovedEvent(fixtureText)

        XCTAssertEqual(event.seq, 14)
        XCTAssertEqual(event.type, "repository_removed")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.refs.repoId, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(event.payload.name, "acme-app")

        assertFixtureBytes(
            try encodeRepositoryRemovedEventJSON(event),
            equalsFixture: fixtureText
        )
    }

    func testMissingBranchErrorFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error_missing_branch.json")
        let envelope = try decodeErrorEnvelope(fixtureText)

        XCTAssertEqual(envelope.error.code, .missingBranch)
        XCTAssertEqual(envelope.error.code.rawValue, "missing_branch")
        XCTAssertEqual(envelope.error.message, "branch does not exist")
        XCTAssertNil(envelope.error.requestId)
        XCTAssertFalse(envelope.error.retryable)
        XCTAssertEqual(envelope.error.details?.repoId, "0190d8f0-0000-7000-8000-000000000310")
        XCTAssertEqual(envelope.error.details?.branch, "release")
        XCTAssertNil(envelope.error.details?.path)
        XCTAssertNil(envelope.error.details?.field)
        XCTAssertNil(envelope.error.details?.verification)

        assertFixtureBytes(try encodeErrorEnvelopeJSON(envelope), equalsFixture: fixtureText)
    }

    func testRepositoryRefusalErrorFixturesRoundTrip() throws {
        let cases: [
            (
                fixture: String,
                code: ErrorCode,
                wire: String,
                message: String,
                field: String?,
                repoId: String?,
                branch: String?
            )
        ] = [
            (
                "error_invalid_repository_name.json",
                .invalidCommand,
                "invalid_command",
                "repository name must not be empty",
                "name",
                nil,
                nil
            ),
            (
                "error_repository_kind_unsupported.json",
                .invalidCommand,
                "invalid_command",
                "repository kind is not supported",
                "kind",
                nil,
                nil
            ),
            (
                "error_local_path_required.json",
                .invalidCommand,
                "invalid_command",
                "local repository requires a local path",
                "localPath",
                nil,
                nil
            ),
            (
                "error_local_path_not_absolute.json",
                .invalidCommand,
                "invalid_command",
                "local path must be absolute",
                "localPath",
                nil,
                nil
            ),
            (
                "error_local_path_not_found.json",
                .invalidCommand,
                "invalid_command",
                "local path does not exist",
                "localPath",
                nil,
                nil
            ),
            (
                "error_local_path_not_git_repository.json",
                .invalidCommand,
                "invalid_command",
                "local path is not a git repository",
                "localPath",
                nil,
                nil
            ),
            (
                "error_integration_branch_invalid.json",
                .invalidCommand,
                "invalid_command",
                "integration branch is not a valid branch name",
                "integrationBranch",
                nil,
                nil
            ),
            (
                "error_release_branch_invalid.json",
                .invalidCommand,
                "invalid_command",
                "release branch is not a valid branch name",
                "releaseBranch",
                nil,
                nil
            ),
            (
                "error_branches_must_differ.json",
                .invalidCommand,
                "invalid_command",
                "integration and release branches must differ",
                "releaseBranch",
                nil,
                nil
            ),
            (
                "error_check_name_empty.json",
                .invalidCommand,
                "invalid_command",
                "check name must not be empty",
                "checks",
                nil,
                nil
            ),
            (
                "error_check_command_empty.json",
                .invalidCommand,
                "invalid_command",
                "check command must not be empty",
                "checks",
                nil,
                nil
            ),
            (
                "error_check_name_duplicate.json",
                .invalidCommand,
                "invalid_command",
                "check names must be unique",
                "checks",
                nil,
                nil
            ),
            (
                "error_too_many_checks.json",
                .invalidCommand,
                "invalid_command",
                "too many checks",
                "checks",
                nil,
                nil
            ),
            (
                "error_required_check_empty.json",
                .invalidCommand,
                "invalid_command",
                "required check name must not be empty",
                "githubRequiredChecks",
                nil,
                nil
            ),
            (
                "error_required_check_duplicate.json",
                .invalidCommand,
                "invalid_command",
                "required check names must be unique",
                "githubRequiredChecks",
                nil,
                nil
            ),
            (
                "error_too_many_required_checks.json",
                .invalidCommand,
                "invalid_command",
                "too many required checks",
                "githubRequiredChecks",
                nil,
                nil
            ),
            (
                "error_risky_path_invalid.json",
                .invalidCommand,
                "invalid_command",
                "risky path must be a relative glob",
                "riskyPaths",
                nil,
                nil
            ),
            (
                "error_too_many_risky_paths.json",
                .invalidCommand,
                "invalid_command",
                "too many risky paths",
                "riskyPaths",
                nil,
                nil
            ),
            (
                "error_default_repo_not_in_project.json",
                .invalidCommand,
                "invalid_command",
                "default repository must belong to the project",
                "defaultRepoId",
                nil,
                nil
            ),
            (
                "error_github_slug_unexpected.json",
                .invalidCommand,
                "invalid_command",
                "local repository must not set a github slug",
                "githubSlug",
                nil,
                nil
            ),
            (
                "error_github_remote_url_unexpected.json",
                .invalidCommand,
                "invalid_command",
                "local repository must not set a github remote URL",
                "githubRemoteUrl",
                nil,
                nil
            ),
            (
                "error_personal_project_locked_repository.json",
                .personalProjectLocked,
                "personal_project_locked",
                "personal project is locked",
                "repository",
                nil,
                nil
            ),
            (
                "error_personal_project_locked_default_repo_id.json",
                .personalProjectLocked,
                "personal_project_locked",
                "personal project is locked",
                "defaultRepoId",
                nil,
                nil
            ),
            (
                "error_repository_is_default.json",
                .conflict,
                "conflict",
                "repository is the project default",
                "defaultRepoId",
                "0190d8f0-0000-7000-8000-000000000310",
                nil
            ),
        ]

        for entry in cases {
            let fixtureText = try loadFixture(entry.fixture)
            let envelope = try decodeErrorEnvelope(fixtureText)

            XCTAssertEqual(envelope.error.code, entry.code, entry.fixture)
            XCTAssertEqual(envelope.error.code.rawValue, entry.wire, entry.fixture)
            XCTAssertEqual(envelope.error.message, entry.message, entry.fixture)
            XCTAssertNil(envelope.error.requestId, entry.fixture)
            XCTAssertFalse(envelope.error.retryable, entry.fixture)
            let details = try XCTUnwrap(envelope.error.details)
            XCTAssertEqual(details.field, entry.field, entry.fixture)
            XCTAssertEqual(details.repoId, entry.repoId, entry.fixture)
            XCTAssertEqual(details.branch, entry.branch, entry.fixture)
            XCTAssertNil(details.path, entry.fixture)
            XCTAssertNil(details.verification, entry.fixture)

            assertFixtureBytes(try encodeErrorEnvelopeJSON(envelope), equalsFixture: fixtureText)
        }
    }

    func testRepositoryFixturesIgnoreUnknownFields() throws {
        try assertUnknownFieldsIgnored(
            fixture: "repository.json",
            decode: { try decodeRepository($0) },
            encode: { try encodeRepositoryJSON($0) }
        ) { root in
            root["futureRepositoryField"] = true
            var checks = try XCTUnwrap(root["checks"] as? [[String: Any]])
            var check = try XCTUnwrap(checks.first)
            check["futureCheckField"] = true
            checks[0] = check
            root["checks"] = checks
        }

        try assertUnknownFieldsIgnored(
            fixture: "repository_detail.json",
            decode: { try decodeRepositoryDetail($0) },
            encode: { try encodeRepositoryDetailJSON($0) }
        ) { root in
            root["futureRepositoryField"] = true
        }

        try assertUnknownFieldsIgnored(
            fixture: "repositories_response.json",
            decode: { try decodeRepositoriesResponse($0) },
            encode: { try encodeRepositoriesResponseJSON($0) }
        ) { root in
            root["futureEnvelopeField"] = true
            var repositories = try XCTUnwrap(root["repositories"] as? [[String: Any]])
            var repository = try XCTUnwrap(repositories.first)
            repository["futureRepositoryField"] = true
            repositories[0] = repository
            root["repositories"] = repositories
        }
    }

    func testRepositoryCommandFixturesIgnoreUnknownFields() throws {
        for fixture in [
            "create_repository_command.json",
            "update_repository_command.json",
            "remove_repository_command.json",
            "set_project_default_repo_command.json",
        ] {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeCommandRequest($0) },
                encode: { try encodeCommandRequestJSON($0) }
            ) { root in
                root["futureEnvelopeField"] = true
                var command = try XCTUnwrap(root["command"] as? [String: Any])
                command["futureCommandField"] = true
                var content = try XCTUnwrap(command["content"] as? [String: Any])
                content["futureContentField"] = true
                command["content"] = content
                root["command"] = command
            }
        }
    }

    func testRepositoryResponseFixturesIgnoreUnknownFields() throws {
        for fixture in [
            "repository_created_response.json",
            "repository_updated_response.json",
            "repository_removed_response.json",
            "project_default_repo_changed_response.json",
        ] {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeCommandResponse($0) },
                encode: { try encodeCommandResponseJSON($0) }
            ) { root in
                root["futureEnvelopeField"] = true
                var result = try XCTUnwrap(root["result"] as? [String: Any])
                result["futureResultField"] = true
                var content = try XCTUnwrap(result["content"] as? [String: Any])
                content["futureContentField"] = true
                result["content"] = content
                root["result"] = result
            }
        }
    }

    func testRepositoryEventFixturesIgnoreUnknownFields() throws {
        try assertUnknownFieldsIgnored(
            fixture: "project_default_repo_changed_event.json",
            decode: { try decodeProjectDefaultRepoChangedEvent($0) },
            encode: { try encodeProjectDefaultRepoChangedEventJSON($0) }
        ) { root in
            try mutateRepositoryEvent(&root)
        }

        try assertUnknownFieldsIgnored(
            fixture: "repository_created_event.json",
            decode: { try decodeRepositoryCreatedEvent($0) },
            encode: { try encodeRepositoryCreatedEventJSON($0) }
        ) { root in
            try mutateRepositoryEvent(&root)
        }

        try assertUnknownFieldsIgnored(
            fixture: "repository_updated_event.json",
            decode: { try decodeRepositoryUpdatedEvent($0) },
            encode: { try encodeRepositoryUpdatedEventJSON($0) }
        ) { root in
            try mutateRepositoryEvent(&root)
        }

        try assertUnknownFieldsIgnored(
            fixture: "repository_removed_event.json",
            decode: { try decodeRepositoryRemovedEvent($0) },
            encode: { try encodeRepositoryRemovedEventJSON($0) }
        ) { root in
            try mutateRepositoryEvent(&root)
        }
    }

    private func mutateRepositoryEvent(_ root: inout [String: Any]) throws {
        root["futureEventField"] = true
        var actor = try XCTUnwrap(root["actor"] as? [String: Any])
        actor["futureActorField"] = true
        root["actor"] = actor
        var refs = try XCTUnwrap(root["refs"] as? [String: Any])
        refs["futureRefId"] = "ignored"
        root["refs"] = refs
        var payload = try XCTUnwrap(root["payload"] as? [String: Any])
        payload["futurePayloadField"] = true
        root["payload"] = payload
    }

    func testMissingBranchErrorIgnoresUnknownFields() throws {
        try assertUnknownFieldsIgnored(
            fixture: "error_missing_branch.json",
            decode: { try decodeErrorEnvelope($0) },
            encode: { try encodeErrorEnvelopeJSON($0) }
        ) { root in
            root["futureEnvelopeField"] = true
            var error = try XCTUnwrap(root["error"] as? [String: Any])
            error["futureErrorField"] = true
            var details = try XCTUnwrap(error["details"] as? [String: Any])
            details["futureDetailField"] = true
            error["details"] = details
            root["error"] = error
        }
    }

    func testRepositoryRefusalErrorFixturesIgnoreUnknownFields() throws {
        for fixture in [
            "error_invalid_repository_name.json",
            "error_repository_kind_unsupported.json",
            "error_local_path_required.json",
            "error_local_path_not_absolute.json",
            "error_local_path_not_found.json",
            "error_local_path_not_git_repository.json",
            "error_integration_branch_invalid.json",
            "error_release_branch_invalid.json",
            "error_branches_must_differ.json",
            "error_check_name_empty.json",
            "error_check_command_empty.json",
            "error_check_name_duplicate.json",
            "error_too_many_checks.json",
            "error_required_check_empty.json",
            "error_required_check_duplicate.json",
            "error_too_many_required_checks.json",
            "error_risky_path_invalid.json",
            "error_too_many_risky_paths.json",
            "error_default_repo_not_in_project.json",
            "error_github_slug_unexpected.json",
            "error_github_remote_url_unexpected.json",
            "error_personal_project_locked_repository.json",
            "error_personal_project_locked_default_repo_id.json",
            "error_repository_is_default.json",
        ] {
            try assertUnknownFieldsIgnored(
                fixture: fixture,
                decode: { try decodeErrorEnvelope($0) },
                encode: { try encodeErrorEnvelopeJSON($0) }
            ) { root in
                root["futureEnvelopeField"] = true
                var error = try XCTUnwrap(root["error"] as? [String: Any])
                error["futureErrorField"] = true
                var details = try XCTUnwrap(error["details"] as? [String: Any])
                details["futureDetailField"] = true
                error["details"] = details
                root["error"] = error
            }
        }
    }
}
