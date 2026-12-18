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
            "internal",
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

        assertFixtureBytes(try encodeSnapshotJSON(snapshot), equalsFixture: fixtureText)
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
        }

        assertFixtureBytes(try encodeCommandRequestJSON(request), equalsFixture: fixtureText)
    }

    func testCommandResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("command_response.json")
        let response = try decodeCommandResponse(fixtureText)

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        switch response.result {
        case .hubNameSet(let payload):
            XCTAssertEqual(payload.hubName, "Studio")
        }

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

        // Placeholder snapshot entries have no wire fields yet, so unknown
        // fields are ignored but the entry itself still round-trips as {}.
        let fixtureText = try loadFixture("snapshot.json")
        var root = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(fixtureText.utf8)) as? [String: Any]
        )
        root["projects"] = [["futureProjectField": true]]
        let mutatedData = try JSONSerialization.data(withJSONObject: root, options: [.sortedKeys])
        let mutatedText = try XCTUnwrap(String(data: mutatedData, encoding: .utf8))

        let snapshot = try decodeSnapshot(mutatedText)
        XCTAssertEqual(snapshot.projects.count, 1)
        let projectJSON = try encodeProjectSnapshotJSON(snapshot.projects[0])
        XCTAssertEqual(projectJSON, "{}\n")

        let encoded = try encodeSnapshotJSON(snapshot)
        let encodedObject = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(encoded.utf8)) as? [String: Any]
        )
        let projects = try XCTUnwrap(encodedObject["projects"] as? [[String: Any]])
        XCTAssertEqual(projects.count, 1)
        XCTAssertTrue(projects[0].isEmpty)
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
}
