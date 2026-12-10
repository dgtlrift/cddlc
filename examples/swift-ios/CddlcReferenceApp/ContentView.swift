// Pick a type, give it CBOR as hex, and see what the generated decoder makes of
// it: the value and its re-encoding, or where and why decoding stopped.

import SwiftUI

struct ContentView: View {
    @State private var selected = Schema.types.first?.name ?? ""
    @State private var input = ""
    @State private var outcome: Outcome?
    @State private var note: String?

    private var current: SchemaType? {
        Schema.types.first { $0.name == selected }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section("Type") {
                    Picker("CDDL type", selection: $selected) {
                        ForEach(Schema.types) { Text($0.name).tag($0.name) }
                    }
                }

                Section {
                    TextField("CBOR as hex", text: $input, axis: .vertical)
                        .font(.system(.footnote, design: .monospaced))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .lineLimit(3...8)
                        .accessibilityIdentifier("input")
                    HStack {
                        Button("Sample", action: loadSample)
                        Button("Truncate", action: truncate)
                            .disabled(input.count < 4)
                        Spacer()
                        Button("Decode", action: decode)
                            .buttonStyle(.borderedProminent)
                            .accessibilityIdentifier("decode")
                    }
                    .buttonStyle(.bordered)
                } header: {
                    Text("Input")
                } footer: {
                    Text(note ?? "CBOR bytes in hex. Truncate drops the last byte, so decoding fails.")
                }

                if let outcome {
                    OutcomeView(outcome: outcome)
                }
            }
            .navigationTitle(Schema.title)
            .onAppear(perform: loadSample)
            .onChange(of: selected) { loadSample() }
        }
    }

    private func loadSample() {
        outcome = nil
        note = nil
        guard let current else { return }
        do {
            input = try current.sampleBytes().map { Hex.grouped($0) } ?? ""
        } catch {
            input = ""
            note = "The sample doesn't encode: \(error)"
        }
    }

    private func truncate() {
        outcome = nil
        guard var bytes = Hex.decode(input), !bytes.isEmpty else { return }
        bytes.removeLast()
        input = Hex.grouped(bytes)
    }

    private func decode() {
        guard let current else { return }
        outcome = roundtrip(current, hex: input)
    }
}

struct OutcomeView: View {
    let outcome: Outcome

    var body: some View {
        switch outcome {
        case let .decoded(d):
            Section("Decoded") {
                Field("Value", d.value)
                Field("Diagnostic notation", d.diagnostic)
                Field("Re-encoded", d.reencoded)
                Label(
                    d.identical ? "Re-encodes byte for byte" : "Re-encodes differently",
                    systemImage: d.identical ? "checkmark.circle" : "exclamationmark.triangle"
                )
                .foregroundStyle(d.identical ? .green : .orange)
                .accessibilityIdentifier("result")
            }
        case let .failed(f):
            Section("Decode failed") {
                Label(f.message, systemImage: "xmark.octagon")
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("result")
                if let path = f.path { Field("Path", path) }
                if let offset = f.offset { Field("Byte offset", String(offset)) }
                if let found = f.found { Field("Found", found) }
                if let expected = f.expected { Field(f.constraint ? "Constraint" : "Expected", expected) }
                ForEach(f.attempts, id: \.self) { Field("Alternative", $0) }
            }
        case let .badHex(why):
            Section {
                Label(why, systemImage: "xmark.octagon")
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("result")
            }
        }
    }
}

/// A labelled value that can be selected and copied.
struct Field: View {
    let label: String
    let value: String

    init(_ label: String, _ value: String) {
        self.label = label
        self.value = value
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label).font(.caption).foregroundStyle(.secondary)
            Text(value)
                .font(.system(.footnote, design: .monospaced))
                .textSelection(.enabled)
        }
    }
}

#Preview {
    ContentView()
}
