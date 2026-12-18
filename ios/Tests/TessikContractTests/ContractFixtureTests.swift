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

    private func assertRoundTrip<T: Codable>(
        _ value: T,
        equalsFixture fixtureText: String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let encoded = try encoder.encode(value)
        let encodedString = try XCTUnwrap(
            String(data: encoded, encoding: .utf8),
            file: file,
            line: line
        )
        let expected = fixtureText.trimmingCharacters(in: .whitespacesAndNewlines)
        XCTAssertEqual(encodedString, expected, file: file, line: line)
        XCTAssertEqual(encoded, Data(expected.utf8), file: file, line: line)
    }

    func testMetaFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("meta.json")
        let meta = try JSONDecoder().decode(MetaResponse.self, from: Data(fixtureText.utf8))

        XCTAssertEqual(meta.hubName, "Tessik")
        XCTAssertEqual(meta.protocolVersion, "1.0.0")

        try assertRoundTrip(meta, equalsFixture: fixtureText)
    }

    func testErrorFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error.json")
        let envelope = try JSONDecoder().decode(ErrorEnvelope.self, from: Data(fixtureText.utf8))

        XCTAssertEqual(envelope.error.code.rawValue, "invalid_command")
        XCTAssertEqual(envelope.error.message, "command is invalid")
        XCTAssertEqual(
            envelope.error.requestId,
            "0190d8f0-0000-7000-8000-000000000000"
        )
        XCTAssertFalse(envelope.error.retryable)

        try assertRoundTrip(envelope, equalsFixture: fixtureText)
    }

    func testErrorWithoutRequestIdFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("error_without_request_id.json")
        let envelope = try JSONDecoder().decode(ErrorEnvelope.self, from: Data(fixtureText.utf8))

        XCTAssertEqual(envelope.error.code.rawValue, "rate_limited")
        XCTAssertEqual(envelope.error.message, "too many requests")
        XCTAssertNil(envelope.error.requestId)
        XCTAssertTrue(envelope.error.retryable)

        try assertRoundTrip(envelope, equalsFixture: fixtureText)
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
            "internal",
        ]

        for rawValue in rawValues {
            let code = ErrorCode(rawValue: rawValue)
            XCTAssertNotNil(code, "missing ErrorCode raw value: \(rawValue)")
            XCTAssertEqual(code?.rawValue, rawValue)
        }
    }

    func testSnapshotFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("snapshot.json")
        let snapshot: Snapshot = try JSONDecoder().decode(
            Snapshot.self,
            from: Data(fixtureText.utf8)
        )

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
        let settingsData = try JSONEncoder().encode(settings)
        XCTAssertEqual(
            try XCTUnwrap(String(data: settingsData, encoding: .utf8)),
            "{}"
        )

        try assertRoundTrip(snapshot, equalsFixture: fixtureText)
    }

    func testEventsFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("events.json")
        let response: EventsResponse = try JSONDecoder().decode(
            EventsResponse.self,
            from: Data(fixtureText.utf8)
        )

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

        let payload: EventPayload = event.payload
        let payloadData = try JSONEncoder().encode(payload)
        XCTAssertEqual(
            try XCTUnwrap(String(data: payloadData, encoding: .utf8)),
            "{}"
        )

        // Swift's synthesized Codable omits optional fields whose value is
        // nil, while the wire fixture carries them as explicit nulls. Compare
        // against the canonical Swift encoding of the decoded value.
        let expectedEncoded =
            #"{"events":[{"actor":{"kind":"host"},"createdAt":"2026-12-16T16:50:20.617Z","payload":{},"refs":{},"seq":1,"type":"example_event"}]}"#
        try assertRoundTrip(response, equalsFixture: expectedEncoded)

        // Decoding the re-encoded value preserves the same event semantics.
        let reencoded = try JSONEncoder().encode(response)
        let redecoded: EventsResponse = try JSONDecoder().decode(
            EventsResponse.self,
            from: reencoded
        )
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
        let request: CommandRequest = try JSONDecoder().decode(
            CommandRequest.self,
            from: Data(fixtureText.utf8)
        )

        XCTAssertEqual(request.commandId, "0190d8f0-0000-7000-8000-000000000000")
        switch request.command {
        case .setHubName(let payload):
            XCTAssertEqual(payload.hubName, "Studio")
        }

        try assertRoundTrip(request, equalsFixture: fixtureText)
    }

    func testCommandResponseFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("command_response.json")
        let response: CommandResponse = try JSONDecoder().decode(
            CommandResponse.self,
            from: Data(fixtureText.utf8)
        )

        XCTAssertEqual(response.commandId, "0190d8f0-0000-7000-8000-000000000000")
        switch response.result {
        case .hubNameSet(let payload):
            XCTAssertEqual(payload.hubName, "Studio")
        }

        try assertRoundTrip(response, equalsFixture: fixtureText)
    }

    func testHubNameSetEventFixtureRoundTrip() throws {
        let fixtureText = try loadFixture("hub_name_set_event.json")
        let event: HubNameSetEvent = try JSONDecoder().decode(
            HubNameSetEvent.self,
            from: Data(fixtureText.utf8)
        )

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

        // Swift's synthesized Codable omits optional fields whose value is
        // nil, while the wire fixture carries them as explicit nulls. Compare
        // against the canonical Swift encoding of the decoded value.
        let expectedEncoded =
            #"{"actor":{"kind":"host"},"createdAt":"2026-12-16T16:50:20.617Z","payload":{"hubName":"Studio"},"refs":{},"seq":1,"type":"hub_name_set"}"#
        try assertRoundTrip(event, equalsFixture: expectedEncoded)
    }
}
