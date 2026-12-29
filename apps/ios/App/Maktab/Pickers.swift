import MaktabKit
import SwiftUI
import UniformTypeIdentifiers
import VisionKit

/// The file browser of the system. The app gets one file, and only what was picked.
struct FilePicker: UIViewControllerRepresentable {
    /// The file, or nil when none was picked.
    let done: (URL?) -> Void

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        // Diagrams and some mail attachments have no type of their own, so the core decides.
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.data], asCopy: false)
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIDocumentPickerViewController, context: Context) {}
    func makeCoordinator() -> Coordinator { Coordinator(done: done) }

    final class Coordinator: NSObject, UIDocumentPickerDelegate {
        private let done: (URL?) -> Void
        init(done: @escaping (URL?) -> Void) { self.done = done }

        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) { done(urls.first) }
        func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) { done(nil) }
    }
}

/// Lets the person choose where a copy goes. The app never learns the place.
struct FileSaver: UIViewControllerRepresentable {
    let file: URL
    /// Whether it was saved.
    let done: (Bool) -> Void

    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker = UIDocumentPickerViewController(forExporting: [file], asCopy: true)
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIDocumentPickerViewController, context: Context) {}
    func makeCoordinator() -> Coordinator { Coordinator(done: done) }

    final class Coordinator: NSObject, UIDocumentPickerDelegate {
        private let done: (Bool) -> Void
        init(done: @escaping (Bool) -> Void) { self.done = done }

        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) { done(true) }
        func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) { done(false) }
    }
}

/// The scanner of the system, which finds the edges of the paper and straightens it.
struct PaperCamera: UIViewControllerRepresentable {
    @MainActor static var available: Bool { VNDocumentCameraViewController.isSupported }
    /// The pages, or nil when there are none.
    let done: (VNDocumentCameraScan?) -> Void

    func makeUIViewController(context: Context) -> VNDocumentCameraViewController {
        let camera = VNDocumentCameraViewController()
        camera.delegate = context.coordinator
        return camera
    }

    func updateUIViewController(_ camera: VNDocumentCameraViewController, context: Context) {}
    func makeCoordinator() -> Coordinator { Coordinator(done: done) }

    final class Coordinator: NSObject, VNDocumentCameraViewControllerDelegate {
        private let done: (VNDocumentCameraScan?) -> Void
        init(done: @escaping (VNDocumentCameraScan?) -> Void) { self.done = done }

        func documentCameraViewController(_ camera: VNDocumentCameraViewController, didFinishWith scan: VNDocumentCameraScan) {
            done(scan)
        }

        func documentCameraViewControllerDidCancel(_ camera: VNDocumentCameraViewController) { done(nil) }
        func documentCameraViewController(_ camera: VNDocumentCameraViewController, didFailWithError error: any Error) { done(nil) }
    }
}
