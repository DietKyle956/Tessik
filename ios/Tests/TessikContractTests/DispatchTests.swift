import Foundation
import XCTest
import TessikContract

final class DispatchTests: XCTestCase {
    private static let repoRoot: URL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent() // DispatchTests.swift -> TessikContractTests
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

    private func mutatedFixture(
        _ name: String,
        mutate: (inout [String: Any]) throws -> Void
    ) throws -> String {
        let fixtureText = try loadFixture(name)
        var object = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(fixtureText.utf8)) as? [String: Any]
        )
        try mutate(&object)
        let data = try JSONSerialization.data(
            withJSONObject: object,
            options: [.sortedKeys]
        )
        return try XCTUnwrap(String(data: data, encoding: .utf8))
    }

    private func eventFrameJSON(eventFixture name: String) throws -> String {
        let eventJSON = try loadFixture(name)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return #"{"event":\#(eventJSON),"kind":"event"}"#
    }

    func testDispatchServerWelcomeFrame() throws {
        let fixtureText = try loadFixture("ws_welcome.json")
        guard case .welcome(let frame) = dispatchServerFrame(json: fixtureText) else {
            XCTFail("expected welcome outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "welcome")
        XCTAssertEqual(frame.protocolVersion, "1.0.0")
        XCTAssertEqual(frame.recordId, "0190d8f0-0000-7000-8000-000000000000")
        XCTAssertEqual(frame.seq, 1234)
    }

    func testDispatchServerHubNameSetEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "hub_name_set_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 1)
        XCTAssertEqual(frame.event.type, "hub_name_set")

        guard case .hubNameSet(let event) = outcome else {
            XCTFail("expected hub_name_set event outcome")
            return
        }
        XCTAssertEqual(event.payload.hubName, "Studio")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertNil(event.refs.projectId)
        XCTAssertNil(event.refs.taskId)
        XCTAssertNil(event.refs.droneId)
        XCTAssertNil(event.refs.cardId)
        XCTAssertNil(event.refs.sessionId)
    }

    func testDispatchServerModelRoleChangedEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "model_role_changed_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 1)
        XCTAssertEqual(frame.event.type, "model_role_changed")

        guard case .modelRoleChanged(let event) = outcome else {
            XCTFail("expected model_role_changed event outcome")
            return
        }
        XCTAssertEqual(event.payload.role, .specialCircumstances)
        XCTAssertEqual(event.payload.provider, .zai)
        XCTAssertEqual(event.payload.modelId, "glm-5.3-flashx")
        XCTAssertEqual(event.payload.thinkingLevel, .high)
    }

    func testDispatchServerProjectCreatedEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "project_created_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 7)
        XCTAssertEqual(frame.event.type, "project_created")

        guard case .projectCreated(let event) = outcome else {
            XCTFail("expected project_created event outcome")
            return
        }
        XCTAssertEqual(event.payload.key, "ACME")
        XCTAssertEqual(event.payload.kind, .standard)
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
    }

    func testDispatchServerProjectUpdatedEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "project_updated_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 8)
        XCTAssertEqual(frame.event.type, "project_updated")

        guard case .projectUpdated(let event) = outcome else {
            XCTFail("expected project_updated event outcome")
            return
        }
        XCTAssertEqual(event.payload.name, "Acme Refined")
        XCTAssertEqual(event.payload.autonomy, .ask)
    }

    func testDispatchServerProjectCurvedBindingChangedEventFrame() throws {
        let frameJSON = try eventFrameJSON(
            eventFixture: "project_curved_binding_changed_event.json"
        )
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 9)
        XCTAssertEqual(frame.event.type, "project_curved_binding_changed")

        guard case .projectCurvedBindingChanged(let event) = outcome else {
            XCTFail("expected project_curved_binding_changed event outcome")
            return
        }
        XCTAssertEqual(event.payload.key, "BETA")
        XCTAssertEqual(event.payload.curvedProjectKey, "TES")
    }

    func testDispatchServerSessionRenewedEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "session_renewed_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 6)
        XCTAssertEqual(frame.event.type, "session_renewed")

        guard case .sessionRenewed(let event) = outcome else {
            XCTFail("expected session_renewed event outcome")
            return
        }
        XCTAssertEqual(event.payload.previousSessionId, "0190d8f0-0000-7000-8000-000000000801")
        XCTAssertEqual(event.payload.sessionId, "0190d8f0-0000-7000-8000-000000000802")
        XCTAssertEqual(event.payload.reason.rawValue, "file_missing")
    }

    func testDispatchServerSessionRenewedResumeFailureEventFrame() throws {
        let frameJSON = try eventFrameJSON(
            eventFixture: "session_renewed_resume_failure_event.json"
        )
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 7)
        XCTAssertEqual(frame.event.type, "session_renewed")

        guard case .sessionRenewed(let event) = outcome else {
            XCTFail("expected session_renewed event outcome")
            return
        }
        XCTAssertEqual(event.payload.reason.rawValue, "file_corrupt")
        XCTAssertEqual(event.payload.resumeFailure?.rawValue, "reported_file_mismatch")
    }

    func testDispatchServerCardCreatedEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "card_created_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 1)
        XCTAssertEqual(frame.event.type, "card_created")

        guard case .cardCreated(let event) = outcome else {
            XCTFail("expected card_created event outcome")
            return
        }
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "open")
    }

    func testDispatchServerCardAnsweredEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "card_answered_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 2)
        XCTAssertEqual(frame.event.type, "card_answered")

        guard case .cardAnswered(let event) = outcome else {
            XCTFail("expected card_answered event outcome")
            return
        }
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.actionId, "action_wait")
        XCTAssertEqual(
            event.payload.resolutionId,
            "0190d8f0-0000-7000-8000-000000000103"
        )
        XCTAssertEqual(event.payload.status.rawValue, "answered")
    }

    func testDispatchServerCardRevisedEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "card_revised_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 2)
        XCTAssertEqual(frame.event.type, "card_revised")

        guard case .cardRevised(let event) = outcome else {
            XCTFail("expected card_revised event outcome")
            return
        }
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "open")
    }

    func testDispatchServerCardWithdrawnEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "card_withdrawn_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 3)
        XCTAssertEqual(frame.event.type, "card_withdrawn")

        guard case .cardWithdrawn(let event) = outcome else {
            XCTFail("expected card_withdrawn event outcome")
            return
        }
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "withdrawn")
    }

    func testDispatchServerCardRepliedEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "card_replied_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 4)
        XCTAssertEqual(frame.event.type, "card_replied")

        guard case .cardReplied(let event) = outcome else {
            XCTFail("expected card_replied event outcome")
            return
        }
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.messageId, "0190d8f0-0000-7000-8000-000000000104")
        XCTAssertEqual(event.payload.status.rawValue, "open")
    }

    func testDispatchServerCardReadEventFrame() throws {
        let frameJSON = try eventFrameJSON(eventFixture: "card_read_event.json")
        guard case .event(let frame, let outcome) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected event outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "event")
        XCTAssertEqual(frame.event.seq, 5)
        XCTAssertEqual(frame.event.type, "card_read")

        guard case .cardRead(let event) = outcome else {
            XCTFail("expected card_read event outcome")
            return
        }
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.status.rawValue, "open")
    }

    func testDispatchServerEventFrameWithUnrecognizedEventTypeRequestsResync() throws {
        let fixtureText = try loadFixture("ws_event.json")
        guard case .snapshotResync = dispatchServerFrame(json: fixtureText) else {
            XCTFail("expected snapshotResync outcome for unrecognized event type")
            return
        }
    }

    func testDispatchServerErrorMessageFrame() throws {
        let fixtureText = try loadFixture("ws_error.json")
        guard case .error(let frame) = dispatchServerFrame(json: fixtureText) else {
            XCTFail("expected error outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "error")
        XCTAssertEqual(frame.error.code.rawValue, "protocol_incompatible")
        XCTAssertEqual(frame.error.message, "protocol version incompatible")
        XCTAssertEqual(frame.error.requestId, "0190d8f0-0000-7000-8000-000000000000")
        XCTAssertFalse(frame.error.retryable)
    }

    func testDispatchServerResyncRequiredFrame() throws {
        let fixtureText = try loadFixture("ws_resync_required.json")
        guard case .resyncRequired(let frame) = dispatchServerFrame(json: fixtureText) else {
            XCTFail("expected resyncRequired outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "resync_required")
        XCTAssertEqual(frame.reason.rawValue, "record_mismatch")
    }

    func testDispatchServerStreamFrame() throws {
        let fixtureText = try loadFixture("ws_stream.json")
        guard case .stream(let frame) = dispatchServerFrame(json: fixtureText) else {
            XCTFail("expected stream outcome")
            return
        }

        XCTAssertEqual(frame.kind.rawValue, "stream")
        XCTAssertEqual(frame.streamId, "0190d8f0-0000-7000-8000-000000000001")
        XCTAssertEqual(frame.streamSeq, 1)
    }

    func testDispatchUnknownServerFrameKindRequestsResync() {
        guard case .snapshotResync = dispatchServerFrame(json: #"{"kind":"future_frame"}"#) else {
            XCTFail("expected snapshotResync outcome for unknown server frame kind")
            return
        }
    }

    func testDispatchMalformedServerFramesRequestResync() {
        let malformedFrames = [
            // Missing required seq.
            #"{"kind":"welcome","protocolVersion":"1.0.0","recordId":"0190d8f0-0000-7000-8000-000000000000"}"#,
            // Wrong type for required streamSeq.
            #"{"kind":"stream","payload":{},"streamId":"0190d8f0-0000-7000-8000-000000000001","streamSeq":"one"}"#,
            // Missing required event object.
            #"{"kind":"event"}"#,
            // Invalid resync reason.
            #"{"kind":"resync_required","reason":"future_reason"}"#,
        ]

        for frameJSON in malformedFrames {
            guard case .snapshotResync = dispatchServerFrame(json: frameJSON) else {
                XCTFail("expected snapshotResync outcome for \(frameJSON)")
                continue
            }
        }
    }

    func testDispatchHubNameSetEventFixture() throws {
        let fixtureText = try loadFixture("hub_name_set_event.json")
        guard case .hubNameSet(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected hubNameSet outcome")
            return
        }

        XCTAssertEqual(event.seq, 1)
        XCTAssertEqual(event.type, "hub_name_set")
        XCTAssertEqual(event.payload.hubName, "Studio")
    }

    func testDispatchModelRoleChangedEventFixture() throws {
        let fixtureText = try loadFixture("model_role_changed_event.json")
        guard case .modelRoleChanged(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected modelRoleChanged outcome")
            return
        }

        XCTAssertEqual(event.seq, 1)
        XCTAssertEqual(event.type, "model_role_changed")
        XCTAssertEqual(event.payload.role, .specialCircumstances)
        XCTAssertEqual(event.payload.provider, .zai)
        XCTAssertEqual(event.payload.modelId, "glm-5.3-flashx")
        XCTAssertEqual(event.payload.thinkingLevel, .high)
    }

    func testDispatchModelRoleChangedClearedEventFixture() throws {
        let fixtureText = try loadFixture("model_role_changed_cleared_event.json")
        guard case .modelRoleChanged(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected modelRoleChanged outcome")
            return
        }

        XCTAssertEqual(event.seq, 2)
        XCTAssertEqual(event.type, "model_role_changed")
        XCTAssertEqual(event.payload.role, .mind)
        XCTAssertNil(event.payload.provider)
        XCTAssertNil(event.payload.modelId)
        XCTAssertNil(event.payload.thinkingLevel)
    }

    func testDispatchProjectCreatedEventFixture() throws {
        let fixtureText = try loadFixture("project_created_event.json")
        guard case .projectCreated(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected projectCreated outcome")
            return
        }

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
    }

    func testDispatchProjectUpdatedEventFixture() throws {
        let fixtureText = try loadFixture("project_updated_event.json")
        guard case .projectUpdated(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected projectUpdated outcome")
            return
        }

        XCTAssertEqual(event.seq, 8)
        XCTAssertEqual(event.type, "project_updated")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(event.payload.key, "ACME")
        XCTAssertEqual(event.payload.name, "Acme Refined")
        XCTAssertEqual(event.payload.autonomy, .ask)
    }

    func testDispatchProjectCurvedBindingChangedEventFixture() throws {
        let fixtureText = try loadFixture("project_curved_binding_changed_event.json")
        guard case .projectCurvedBindingChanged(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected projectCurvedBindingChanged outcome")
            return
        }

        XCTAssertEqual(event.seq, 9)
        XCTAssertEqual(event.type, "project_curved_binding_changed")
        XCTAssertEqual(event.refs.projectId, "0190d8f0-0000-7000-8000-000000000006")
        XCTAssertEqual(event.payload.key, "BETA")
        XCTAssertEqual(event.payload.curvedBaseUrl, "https://tracker.example.com")
        XCTAssertEqual(event.payload.curvedProjectKey, "TES")
    }

    func testDispatchProjectCurvedBindingClearedEventFixture() throws {
        let fixtureText = try loadFixture("project_curved_binding_cleared_event.json")
        guard case .projectCurvedBindingChanged(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected projectCurvedBindingChanged outcome")
            return
        }

        XCTAssertEqual(event.seq, 10)
        XCTAssertEqual(event.type, "project_curved_binding_changed")
        XCTAssertEqual(event.payload.key, "BETA")
        XCTAssertNil(event.payload.curvedBaseUrl)
        XCTAssertNil(event.payload.curvedProjectKey)
    }

    func testDispatchMalformedProjectEventPayloadsRequestResync() throws {
        let unknownKind = try mutatedFixture("project_created_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["kind"] = "future_kind"
            root["payload"] = payload
        }
        guard case .snapshotResync(let reason) = dispatchEvent(json: unknownKind) else {
            XCTFail("expected snapshotResync outcome for unknown project kind")
            return
        }
        XCTAssertTrue(reason.contains("event_payload_decode_failed"))

        let missingName = try mutatedFixture("project_updated_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload.removeValue(forKey: "name")
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: missingName) else {
            XCTFail("expected snapshotResync outcome for missing project_updated name")
            return
        }

        let missingKey = try mutatedFixture("project_curved_binding_cleared_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload.removeValue(forKey: "key")
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: missingKey) else {
            XCTFail("expected snapshotResync outcome for missing cleared binding key")
            return
        }
    }

    func testDispatchMalformedModelRoleChangedEventPayloadRequestsResync() throws {
        let raw = try mutatedFixture("model_role_changed_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["role"] = "future_role"
            root["payload"] = payload
        }
        guard case .snapshotResync(let reason) = dispatchEvent(json: raw) else {
            XCTFail("expected snapshotResync outcome")
            return
        }
        XCTAssertTrue(reason.contains("event_payload_decode_failed"))
    }

    func testDispatchSessionRenewedEventFixture() throws {
        let fixtureText = try loadFixture("session_renewed_event.json")
        guard case .sessionRenewed(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected sessionRenewed outcome")
            return
        }

        XCTAssertEqual(event.seq, 6)
        XCTAssertEqual(event.type, "session_renewed")
        XCTAssertEqual(event.payload.reason.rawValue, "file_missing")
    }

    func testDispatchSessionRenewedResumeFailureEventFixture() throws {
        let fixtureText = try loadFixture("session_renewed_resume_failure_event.json")
        guard case .sessionRenewed(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected sessionRenewed outcome")
            return
        }

        XCTAssertEqual(event.seq, 7)
        XCTAssertEqual(event.type, "session_renewed")
        XCTAssertEqual(event.payload.reason.rawValue, "file_corrupt")
        XCTAssertEqual(event.payload.resumeFailure?.rawValue, "reported_file_mismatch")
    }

    func testDispatchSessionRenewedFutureResumeFailureRequestsSnapshotResync() throws {
        let fixtureText = try mutatedFixture("session_renewed_resume_failure_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["resumeFailure"] = "future_failure"
            root["payload"] = payload
        }
        guard case .snapshotResync(let reason) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected snapshotResync outcome")
            return
        }
        XCTAssertTrue(reason.contains("event_payload_decode_failed"))
    }

    func testDispatchCardCreatedEventFixture() throws {
        let fixtureText = try loadFixture("card_created_event.json")
        guard case .cardCreated(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected cardCreated outcome")
            return
        }

        XCTAssertEqual(event.seq, 1)
        XCTAssertEqual(event.type, "card_created")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.revisionId, "0190d8f0-0000-7000-8000-000000000102")
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "open")
    }

    func testDispatchCardAnsweredEventFixture() throws {
        let fixtureText = try loadFixture("card_answered_event.json")
        guard case .cardAnswered(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected cardAnswered outcome")
            return
        }

        XCTAssertEqual(event.seq, 2)
        XCTAssertEqual(event.type, "card_answered")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(
            event.payload.revisionId,
            "0190d8f0-0000-7000-8000-000000000102"
        )
        XCTAssertEqual(event.payload.actionId, "action_wait")
        XCTAssertEqual(
            event.payload.resolutionId,
            "0190d8f0-0000-7000-8000-000000000103"
        )
        XCTAssertEqual(event.payload.status.rawValue, "answered")
    }

    func testDispatchCardRevisedEventFixture() throws {
        let fixtureText = try loadFixture("card_revised_event.json")
        guard case .cardRevised(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected cardRevised outcome")
            return
        }

        XCTAssertEqual(event.seq, 2)
        XCTAssertEqual(event.type, "card_revised")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(
            event.payload.revisionId,
            "0190d8f0-0000-7000-8000-000000000102"
        )
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "open")
    }

    func testDispatchCardWithdrawnEventFixture() throws {
        let fixtureText = try loadFixture("card_withdrawn_event.json")
        guard case .cardWithdrawn(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected cardWithdrawn outcome")
            return
        }

        XCTAssertEqual(event.seq, 3)
        XCTAssertEqual(event.type, "card_withdrawn")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(
            event.payload.revisionId,
            "0190d8f0-0000-7000-8000-000000000102"
        )
        XCTAssertEqual(event.payload.title, "Could not reach DeepSeek")
        XCTAssertEqual(event.payload.status.rawValue, "withdrawn")
    }

    func testDispatchCardRepliedEventFixture() throws {
        let fixtureText = try loadFixture("card_replied_event.json")
        guard case .cardReplied(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected cardReplied outcome")
            return
        }

        XCTAssertEqual(event.seq, 4)
        XCTAssertEqual(event.type, "card_replied")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.messageId, "0190d8f0-0000-7000-8000-000000000104")
        XCTAssertEqual(event.payload.status.rawValue, "open")
    }

    func testDispatchCardReadEventFixture() throws {
        let fixtureText = try loadFixture("card_read_event.json")
        guard case .cardRead(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected cardRead outcome")
            return
        }

        XCTAssertEqual(event.seq, 5)
        XCTAssertEqual(event.type, "card_read")
        XCTAssertEqual(event.actor.kind.rawValue, "host")
        XCTAssertEqual(event.refs.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(event.payload.status.rawValue, "open")
    }

    func testDispatchMalformedCardRevisedAndWithdrawnEventPayloadsRequestResync() throws {
        let revisedMissingTitle = try mutatedFixture("card_revised_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload.removeValue(forKey: "title")
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: revisedMissingTitle) else {
            XCTFail("expected snapshotResync outcome for missing card_revised payload field")
            return
        }

        let withdrawnUnknownStatus = try mutatedFixture("card_withdrawn_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["status"] = "future_status"
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: withdrawnUnknownStatus) else {
            XCTFail("expected snapshotResync outcome for unknown card_withdrawn status")
            return
        }
    }

    func testDispatchMalformedCardRepliedAndReadEventPayloadsRequestResync() throws {
        let repliedMissingMessageId = try mutatedFixture("card_replied_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload.removeValue(forKey: "messageId")
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: repliedMissingMessageId) else {
            XCTFail("expected snapshotResync outcome for missing card_replied payload field")
            return
        }

        let readUnknownStatus = try mutatedFixture("card_read_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["status"] = "future_status"
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: readUnknownStatus) else {
            XCTFail("expected snapshotResync outcome for unknown card_read status")
            return
        }
    }

    func testDispatchMalformedCardAnsweredEventPayloadRequestsResync() throws {
        let malformed = try mutatedFixture("card_answered_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload.removeValue(forKey: "resolutionId")
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: malformed) else {
            XCTFail("expected snapshotResync outcome for missing card_answered payload field")
            return
        }
    }

    func testDispatchUnknownEventTypeRequestsResync() throws {
        let unknownEvent = try mutatedFixture("hub_name_set_event.json") { root in
            root["type"] = "future_event"
        }

        guard case .snapshotResync = dispatchEvent(json: unknownEvent) else {
            XCTFail("expected snapshotResync outcome for unknown event type")
            return
        }
    }

    func testDispatchMalformedKnownEventPayloadRequestsResync() throws {
        let missingPayloadField = try mutatedFixture("hub_name_set_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload.removeValue(forKey: "hubName")
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: missingPayloadField) else {
            XCTFail("expected snapshotResync outcome for missing hubName payload field")
            return
        }

        let wrongPayloadFieldType = try mutatedFixture("hub_name_set_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["hubName"] = 42
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: wrongPayloadFieldType) else {
            XCTFail("expected snapshotResync outcome for wrong hubName payload type")
            return
        }
    }

    func testDispatchMalformedSessionRenewedEventPayloadRequestsResync() throws {
        let missingReason = try mutatedFixture("session_renewed_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload.removeValue(forKey: "reason")
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: missingReason) else {
            XCTFail("expected snapshotResync outcome for missing session_renewed reason")
            return
        }

        let unknownReason = try mutatedFixture("session_renewed_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["reason"] = "future_reason"
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: unknownReason) else {
            XCTFail("expected snapshotResync outcome for unknown session_renewed reason")
            return
        }
    }

    func testDispatchMalformedCardCreatedEventPayloadRequestsResync() throws {
        let malformed = try mutatedFixture("card_created_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload.removeValue(forKey: "title")
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: malformed) else {
            XCTFail("expected snapshotResync outcome for missing card_created payload field")
            return
        }

        let wrongPayloadFieldType = try mutatedFixture("card_created_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["status"] = "future_status"
            root["payload"] = payload
        }
        guard case .snapshotResync = dispatchEvent(json: wrongPayloadFieldType) else {
            XCTFail("expected snapshotResync outcome for unknown card_created status")
            return
        }
    }

    func testDispatchKnownErrorFixtureReturnsTypedError() throws {
        let fixtureText = try loadFixture("error.json")
        // error.json is an ErrorEnvelope; dispatchError operates on the
        // ErrorBody carried inside its "error" field.
        let envelope = try decodeErrorEnvelope(fixtureText)
        let bodyJSON = try encodeErrorBodyJSON(envelope.error)
        guard case .typed(let body) = dispatchError(json: bodyJSON) else {
            XCTFail("expected typed error outcome")
            return
        }

        XCTAssertEqual(body.code.rawValue, "invalid_command")
        XCTAssertEqual(body.message, "command is invalid")
        XCTAssertEqual(body.requestId, "0190d8f0-0000-7000-8000-000000000000")
        XCTAssertFalse(body.retryable)
    }

    func testDispatchPersonalProjectLockedErrorReturnsTypedDetails() throws {
        let fixtureText = try loadFixture("error_personal_project_locked.json")
        let envelope = try decodeErrorEnvelope(fixtureText)
        let bodyJSON = try encodeErrorBodyJSON(envelope.error)
        guard case .typed(let body) = dispatchError(json: bodyJSON) else {
            XCTFail("expected typed error outcome")
            return
        }

        XCTAssertEqual(body.code, .personalProjectLocked)
        XCTAssertEqual(body.message, "personal project is locked")
        XCTAssertNil(body.requestId)
        XCTAssertFalse(body.retryable)
        XCTAssertEqual(body.details?.field, "autonomy")
        XCTAssertNil(body.details?.repoId)
    }

    func testDispatchPersonalProjectLockedCurvedBindingErrorReturnsTypedDetails() throws {
        let fixtureText = try loadFixture("error_personal_project_locked_curved_binding.json")
        let envelope = try decodeErrorEnvelope(fixtureText)
        let bodyJSON = try encodeErrorBodyJSON(envelope.error)
        guard case .typed(let body) = dispatchError(json: bodyJSON) else {
            XCTFail("expected typed error outcome")
            return
        }

        XCTAssertEqual(body.code, .personalProjectLocked)
        XCTAssertEqual(body.message, "personal project is locked")
        XCTAssertNil(body.requestId)
        XCTAssertFalse(body.retryable)
        XCTAssertEqual(body.details?.field, "curvedBinding")
        XCTAssertNil(body.details?.repoId)
    }

    func testDispatchUnknownErrorCodeReturnsGenericFallback() {
        let errorJSON = #"{"code":"future_error_code","message":"something new","requestId":"0190d8f0-0000-7000-8000-000000000000","retryable":true}"#
        guard case .generic(let body) = dispatchError(json: errorJSON) else {
            XCTFail("expected generic error fallback")
            return
        }

        XCTAssertEqual(body.code, "future_error_code")
        XCTAssertEqual(body.message, "something new")
        XCTAssertEqual(body.requestId, "0190d8f0-0000-7000-8000-000000000000")
        XCTAssertTrue(body.retryable)
    }

    func testDispatchUnknownErrorCodeWithoutRequestIdPreservesNil() {
        let errorJSON = #"{"code":"future_error_code","message":"something new","retryable":false}"#
        guard case .generic(let body) = dispatchError(json: errorJSON) else {
            XCTFail("expected generic error fallback")
            return
        }

        XCTAssertEqual(body.code, "future_error_code")
        XCTAssertEqual(body.message, "something new")
        XCTAssertNil(body.requestId)
        XCTAssertFalse(body.retryable)
    }

    func testDispatchServerErrorFrameWithUnknownCodeReturnsGenericError() {
        let frameJSON = #"{"error":{"code":"future_error_code","message":"something new","requestId":"0190d8f0-0000-7000-8000-000000000000","retryable":true},"kind":"error"}"#
        guard case .genericError(let body) = dispatchServerFrame(json: frameJSON) else {
            XCTFail("expected genericError outcome for unknown error code")
            return
        }

        XCTAssertEqual(body.code, "future_error_code")
        XCTAssertEqual(body.message, "something new")
        XCTAssertEqual(body.requestId, "0190d8f0-0000-7000-8000-000000000000")
        XCTAssertTrue(body.retryable)
    }

    func testDispatchCommandFixture() throws {
        let fixtureText = try loadFixture("command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .setHubName(let payload) = command else {
            XCTFail("expected setHubName command")
            return
        }
        XCTAssertEqual(payload.hubName, "Studio")
    }

    func testDispatchCommandResultFixture() throws {
        let fixtureText = try loadFixture("command_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .hubNameSet(let payload) = result else {
            XCTFail("expected hubNameSet result")
            return
        }
        XCTAssertEqual(payload.hubName, "Studio")
    }

    func testDispatchSetRoleOverrideCommandFixture() throws {
        let fixtureText = try loadFixture("set_role_override_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .setRoleOverride(let payload) = command else {
            XCTFail("expected setRoleOverride command")
            return
        }
        XCTAssertEqual(payload.role, "special_circumstances")
        XCTAssertEqual(payload.provider, "zai")
        XCTAssertEqual(payload.modelId, "glm-5.3-flashx")
        XCTAssertEqual(payload.thinkingLevel, "high")
    }

    func testDispatchClearRoleOverrideCommandFixture() throws {
        let fixtureText = try loadFixture("clear_role_override_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .clearRoleOverride(let payload) = command else {
            XCTFail("expected clearRoleOverride command")
            return
        }
        XCTAssertEqual(payload.role, "mind")
    }

    func testDispatchRoleOverrideSetResultFixture() throws {
        let fixtureText = try loadFixture("role_override_set_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .roleOverrideSet(let payload) = result else {
            XCTFail("expected roleOverrideSet result")
            return
        }
        XCTAssertEqual(payload.role, .specialCircumstances)
        XCTAssertEqual(payload.assignment.provider, .zai)
        XCTAssertEqual(payload.assignment.modelId, "glm-5.3-flashx")
        XCTAssertEqual(payload.assignment.thinkingLevel, .high)
    }

    func testDispatchRoleOverrideClearedResultFixture() throws {
        let fixtureText = try loadFixture("role_override_cleared_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .roleOverrideCleared(let payload) = result else {
            XCTFail("expected roleOverrideCleared result")
            return
        }
        XCTAssertEqual(payload.role, .mind)
    }

    func testDispatchCreateProjectCommandFixture() throws {
        let fixtureText = try loadFixture("create_project_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .createProject(let payload) = command else {
            XCTFail("expected createProject command")
            return
        }
        XCTAssertEqual(payload.key, "ACME")
        XCTAssertEqual(payload.name, "Acme Operations")
        XCTAssertEqual(payload.autonomy, "open_pr")
    }

    func testDispatchUpdateProjectCommandFixture() throws {
        let fixtureText = try loadFixture("update_project_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .updateProject(let payload) = command else {
            XCTFail("expected updateProject command")
            return
        }
        XCTAssertEqual(payload.projectId, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(payload.name, "Acme Refined")
        XCTAssertEqual(payload.autonomy, "ask")
    }

    func testDispatchSetProjectCurvedBindingCommandFixture() throws {
        let fixtureText = try loadFixture("set_project_curved_binding_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .setProjectCurvedBinding(let payload) = command else {
            XCTFail("expected setProjectCurvedBinding command")
            return
        }
        XCTAssertEqual(payload.projectId, "0190d8f0-0000-7000-8000-000000000006")
        XCTAssertEqual(payload.curvedBaseUrl, "https://tracker.example.com")
        XCTAssertEqual(payload.curvedProjectKey, "TES")
    }

    func testDispatchClearProjectCurvedBindingCommandFixture() throws {
        let fixtureText = try loadFixture("clear_project_curved_binding_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .clearProjectCurvedBinding(let payload) = command else {
            XCTFail("expected clearProjectCurvedBinding command")
            return
        }
        XCTAssertEqual(payload.projectId, "0190d8f0-0000-7000-8000-000000000006")
    }

    func testDispatchProjectCreatedResultFixture() throws {
        let fixtureText = try loadFixture("project_created_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .projectCreated(let project) = result else {
            XCTFail("expected projectCreated result")
            return
        }
        XCTAssertEqual(project.id, "0190d8f0-0000-7000-8000-000000000003")
        XCTAssertEqual(project.key, "ACME")
        XCTAssertEqual(project.name, "Acme Operations")
        XCTAssertEqual(project.kind, .standard)
        XCTAssertEqual(project.autonomy, .openPr)
        XCTAssertNil(project.defaultRepoId)
        XCTAssertNil(project.curvedBaseUrl)
        XCTAssertNil(project.curvedProjectKey)
    }

    func testDispatchProjectUpdatedResultFixture() throws {
        let fixtureText = try loadFixture("project_updated_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .projectUpdated(let project) = result else {
            XCTFail("expected projectUpdated result")
            return
        }
        XCTAssertEqual(project.key, "ACME")
        XCTAssertEqual(project.name, "Acme Refined")
        XCTAssertEqual(project.autonomy, .ask)
        XCTAssertEqual(project.updatedAt, "2026-12-30T09:05:00.000Z")
    }

    func testDispatchProjectCurvedBindingChangedResultFixture() throws {
        let fixtureText = try loadFixture("project_curved_binding_changed_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .projectCurvedBindingChanged(let project) = result else {
            XCTFail("expected projectCurvedBindingChanged result")
            return
        }
        XCTAssertEqual(project.key, "BETA")
        XCTAssertEqual(project.curvedBaseUrl, "https://tracker.example.com")
        XCTAssertEqual(project.curvedProjectKey, "TES")
    }

    func testDispatchMalformedProjectCommandAndResultPayloadsFail() {
        guard case .failure = dispatchCommand(
            json: #"{"type":"create_project"}"#
        ) else {
            XCTFail("expected failure outcome for missing create_project content")
            return
        }

        guard case .failure = dispatchCommand(
            json: #"{"type":"create_project","content":{"key":42,"name":"Acme Operations"}}"#
        ) else {
            XCTFail("expected failure outcome for wrong create_project key type")
            return
        }

        guard case .failure = dispatchCommand(
            json: #"{"type":"set_project_curved_binding","content":{"curvedBaseUrl":"https://tracker.example.com","projectId":"0190d8f0-0000-7000-8000-000000000006"}}"#
        ) else {
            XCTFail("expected failure outcome for missing set_project_curved_binding curvedProjectKey")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"project_created"}"#
        ) else {
            XCTFail("expected failure outcome for missing project_created content")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"project_updated","content":{"autonomy":"open_pr","createdAt":"2026-12-30T09:00:00.000Z","id":"0190d8f0-0000-7000-8000-000000000003","key":"ACME","kind":"future_kind","name":"Acme Operations","updatedAt":"2026-12-30T09:00:00.000Z"}}"#
        ) else {
            XCTFail("expected failure outcome for unknown project kind")
            return
        }
    }

    func testDispatchAnswerCardCommandFixture() throws {
        let fixtureText = try loadFixture("answer_card_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .answerCard(let payload) = command else {
            XCTFail("expected answerCard command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.actionId, "action_wait")
        XCTAssertNil(payload.answers)

        let withAnswersText = try loadFixture("answer_card_command_answers.json")
        let withAnswers = try decodeCommandRequest(withAnswersText)
        let withAnswersCommandJSON = try encodeCommandJSON(withAnswers.command)
        guard case .command(let decoded) = dispatchCommand(json: withAnswersCommandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .answerCard(let withAnswersPayload) = decoded else {
            XCTFail("expected answerCard command")
            return
        }
        XCTAssertEqual(withAnswersPayload.answers?.count, 1)
        XCTAssertEqual(withAnswersPayload.answers?.first?.name, "q1")
        XCTAssertEqual(withAnswersPayload.answers?.first?.value, "Yes")
    }

    func testDispatchCardAnsweredResultFixture() throws {
        let fixtureText = try loadFixture("card_answered_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .cardAnswered(let payload) = result else {
            XCTFail("expected cardAnswered result")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(
            payload.resolutionId,
            "0190d8f0-0000-7000-8000-000000000103"
        )
    }

    func testDispatchWithdrawCardCommandFixture() throws {
        let fixtureText = try loadFixture("withdraw_card_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .withdrawCard(let payload) = command else {
            XCTFail("expected withdrawCard command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
    }

    func testDispatchCardWithdrawnResultFixture() throws {
        let fixtureText = try loadFixture("card_withdrawn_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .cardWithdrawn(let payload) = result else {
            XCTFail("expected cardWithdrawn result")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
    }

    func testDispatchReplyToCardCommandFixture() throws {
        let fixtureText = try loadFixture("reply_to_card_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .replyToCard(let payload) = command else {
            XCTFail("expected replyToCard command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.body, "Retrying with the other provider.")
    }

    func testDispatchMarkCardReadCommandFixture() throws {
        let fixtureText = try loadFixture("mark_card_read_command.json")
        let request = try decodeCommandRequest(fixtureText)
        let commandJSON = try encodeCommandJSON(request.command)

        guard case .command(let command) = dispatchCommand(json: commandJSON) else {
            XCTFail("expected command outcome")
            return
        }
        guard case .markCardRead(let payload) = command else {
            XCTFail("expected markCardRead command")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
    }

    func testDispatchCardRepliedResultFixture() throws {
        let fixtureText = try loadFixture("card_replied_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .cardReplied(let payload) = result else {
            XCTFail("expected cardReplied result")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
        XCTAssertEqual(payload.messageId, "0190d8f0-0000-7000-8000-000000000104")
    }

    func testDispatchCardReadResultFixture() throws {
        let fixtureText = try loadFixture("card_read_response.json")
        let response = try decodeCommandResponse(fixtureText)
        let resultJSON = try encodeCommandResultJSON(response.result)

        guard case .result(let result) = dispatchCommandResult(json: resultJSON) else {
            XCTFail("expected command result outcome")
            return
        }
        guard case .cardRead(let payload) = result else {
            XCTFail("expected cardRead result")
            return
        }
        XCTAssertEqual(payload.cardId, "0190d8f0-0000-7000-8000-000000000101")
    }

    func testDispatchMalformedWithdrawCommandAndResultPayloadsFail() {
        guard case .failure = dispatchCommand(
            json: #"{"type":"withdraw_card"}"#
        ) else {
            XCTFail("expected failure outcome for missing withdraw_card content")
            return
        }

        guard case .failure = dispatchCommand(
            json: #"{"type":"withdraw_card","content":{"cardId":42}}"#
        ) else {
            XCTFail("expected failure outcome for wrong withdraw_card cardId type")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"card_withdrawn"}"#
        ) else {
            XCTFail("expected failure outcome for missing card_withdrawn content")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"card_withdrawn","content":{}}"#
        ) else {
            XCTFail("expected failure outcome for missing card_withdrawn cardId")
            return
        }
    }

    func testDispatchMalformedReplyAndReadCommandAndResultPayloadsFail() {
        guard case .failure = dispatchCommand(
            json: #"{"type":"reply_to_card","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101"}}"#
        ) else {
            XCTFail("expected failure outcome for missing reply_to_card body")
            return
        }

        guard case .failure = dispatchCommand(
            json: #"{"type":"mark_card_read"}"#
        ) else {
            XCTFail("expected failure outcome for missing mark_card_read content")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"card_replied","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101"}}"#
        ) else {
            XCTFail("expected failure outcome for missing card_replied messageId")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"card_read","content":{}}"#
        ) else {
            XCTFail("expected failure outcome for missing card_read cardId")
            return
        }
    }

    func testDispatchMalformedRoleOverrideCommandAndResultPayloadsFail() {
        guard case .failure = dispatchCommand(
            json: #"{"type":"set_role_override"}"#
        ) else {
            XCTFail("expected failure outcome for missing set_role_override content")
            return
        }

        guard case .failure = dispatchCommand(
            json: #"{"type":"set_role_override","content":{"role":42,"provider":"zai"}}"#
        ) else {
            XCTFail("expected failure outcome for wrong set_role_override role type")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"role_override_set","content":{"role":"special_circumstances"}}"#
        ) else {
            XCTFail("expected failure outcome for missing role_override_set assignment")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"role_override_cleared","content":{"role":"future_role"}}"#
        ) else {
            XCTFail("expected failure outcome for unknown role_override_cleared role")
            return
        }
    }

    func testDispatchUnknownCommandAndResultTagsFail() {
        guard case .failure = dispatchCommand(
            json: #"{"type":"future_command","content":{}}"#
        ) else {
            XCTFail("expected failure outcome for unknown command tag")
            return
        }

        guard case .failure = dispatchCommandResult(
            json: #"{"type":"future_result","content":{}}"#
        ) else {
            XCTFail("expected failure outcome for unknown result tag")
            return
        }
    }

    func testDispatchTurnCutoffOpenedEventFixture() throws {
        let fixtureText = try loadFixture("turn_cutoff_opened_event.json")
        guard case .turnCutoffOpened(let event) = dispatchEvent(json: fixtureText) else {
            XCTFail("expected turnCutoffOpened outcome")
            return
        }

        XCTAssertEqual(event.seq, 8)
        XCTAssertEqual(event.type, "turn_cutoff_opened")
        XCTAssertEqual(event.payload.kind, .rateLimited)
        XCTAssertEqual(event.payload.status, .open)
        XCTAssertEqual(event.payload.stopReason, "error")
    }

    func testDispatchTurnCutoffUnknownKindRequestsSnapshotResync() throws {
        let raw = try mutatedFixture("turn_cutoff_opened_event.json") { root in
            var payload = try XCTUnwrap(root["payload"] as? [String: Any])
            payload["kind"] = "future_kind"
            root["payload"] = payload
        }
        guard case .snapshotResync(let reason) = dispatchEvent(json: raw) else {
            XCTFail("expected snapshotResync outcome")
            return
        }
        XCTAssertTrue(reason.contains("event_payload_decode_failed"))
    }

    func testDispatchKnownClientFrameFixtures() throws {
        let helloFixture = try loadFixture("ws_hello.json")
        guard case .hello(let hello) = dispatchClientFrame(json: helloFixture) else {
            XCTFail("expected hello outcome")
            return
        }
        XCTAssertEqual(hello.kind.rawValue, "hello")
        XCTAssertEqual(hello.afterSeq, 1234)
        XCTAssertEqual(hello.protocolVersion, "1.0.0")
        XCTAssertEqual(hello.recordId, "0190d8f0-0000-7000-8000-000000000000")

        let subscribeFixture = try loadFixture("ws_subscribe_stream.json")
        guard case .subscribeStream(let subscribe) = dispatchClientFrame(json: subscribeFixture) else {
            XCTFail("expected subscribeStream outcome")
            return
        }
        XCTAssertEqual(subscribe.streamId, "0190d8f0-0000-7000-8000-000000000001")
        XCTAssertEqual(subscribe.topic.kind.rawValue, "session")
        XCTAssertEqual(subscribe.topic.sessionId, "0190d8f0-0000-7000-8000-000000000002")

        let unsubscribeFixture = try loadFixture("ws_unsubscribe_stream.json")
        guard case .unsubscribeStream(let unsubscribe) = dispatchClientFrame(json: unsubscribeFixture) else {
            XCTFail("expected unsubscribeStream outcome")
            return
        }
        XCTAssertEqual(unsubscribe.kind.rawValue, "unsubscribe_stream")
        XCTAssertEqual(unsubscribe.streamId, "0190d8f0-0000-7000-8000-000000000001")
    }

    func testDispatchClientFrameUnknownKindAndMalformedPayloadFail() {
        guard case .failure = dispatchClientFrame(json: #"{"kind":"future_frame"}"#) else {
            XCTFail("expected failure outcome for unknown client frame kind")
            return
        }

        let malformedHello = #"{"kind":"hello","protocolVersion":"1.0.0","recordId":"0190d8f0-0000-7000-8000-000000000000"}"#
        guard case .failure = dispatchClientFrame(json: malformedHello) else {
            XCTFail("expected failure outcome for malformed hello frame")
            return
        }
    }
}
