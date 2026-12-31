import Foundation
import MaktabMobile

/// Every text of the app. The words themselves are in `Resources`, in both languages.
public enum Word: String, CaseIterable, Sendable {
    case appName, language, settings, back, close, openFile, openFileDetail, scan, scanDetail, samples
    case opening, export, edit, pen, undo, signatures, pageColour, pageCount, sheet, incomplete, exported
    case inkLeftOut, editHint, editText, editEmpty, scanRefused, signNone, signSignedDetail, signVerifiedDetail
    case signModifiedDetail, signUnavailableDetail, signRevision, signTimestamp, signCovers, signCoversPart
    case approveTitle, approveDetail, approveAction, approveDone, approvePrompt, approveUnavailable, account
    case signIn, organisation, region, regionKsa, regionEu, regionUs, signInClosed, signInCancelled
    case signInDone, theme, themeSystem, themeLight, themeDark, hideContent, hideContentDetail
    case errorUnsupported, errorPermission, errorBudget, errorKey, errorStale, errorOffline, errorInternal
    case errorNoCamera, inbox, inboxPdf, inboxOffice, inboxDiagram, inboxImage, inboxOther, inboxRemove
    case undoEdit, redoEdit, changeRefused, bold, italic, underline, strikethrough, textKind, bodyText
    case headingLevel, alignStart, alignCenter, alignEnd, alignJustify, bulletedList, numberedList, textLtr
    case textRtl, fillTools, fillFrom, fillTo, fillCopy, fillSeries, fillWrong, fillDone, slideTools
    case slideNow, slideEarlier, slideLater, slideCopy, slideDelete, slidePrevious, slideNext, objectLeft
    case objectRight, objectUp, objectDown, objectWider, objectNarrower, objectTaller, objectShorter
    case objectShape, objectTable, objectPicture, objectChart, objectOther, objectsEmpty, layerTools
    case layerFirst, layerItems, layerShow, layerHide, layerLock, layerUnlock, layerName, layerAdd, arrange
    case arrangeTopDown, arrangeLeftToRight, arrangeRightToLeft, arrangeTree, arrangeOrganization
    case arrangeCircle, arrangeOrganic, arrangeMindMap, arrangeCompact, formTools, formMissing, formMore
    case formClear, formRequired, formChoose, formBox, issueReadOnly, issueDate, issueNumber, issueDigits
    case issueLetter, issueTooLong
}

/// Speaks one of the two languages, whatever the device speaks.
public struct Words: Sendable {
    public let language: Language

    public init(_ language: Language) { self.language = language }

    public func callAsFunction(_ word: Word, _ values: Int...) -> String {
        let text = Self.bundle(language)?.localizedString(forKey: word.rawValue, value: nil, table: nil) ?? word.rawValue
        return values.isEmpty ? text : String(format: text, locale: language.locale, arguments: values)
    }

    /// What went wrong, and what to do about it.
    public func callAsFunction(_ failure: FailureCode) -> String {
        switch failure {
        case .unsupported, .partial: self(.errorUnsupported)
        case .permissionLost: self(.errorPermission)
        case .budgetExceeded: self(.errorBudget)
        case .keyLocked: self(.errorKey)
        case .stale, .cancelled: self(.errorStale)
        case .offline: self(.errorOffline)
        case .internal: self(.errorInternal)
        }
    }

    /// Why a change was not made. Unlike a file, a change that is not supported is not damaged.
    public func refusal(_ error: any Error) -> String {
        let code = FailureCode(error)
        return code == .unsupported ? self(.changeRefused) : self(code)
    }

    static func bundle(_ language: Language) -> Bundle? {
        Bundle.module.path(forResource: language.rawValue, ofType: "lproj").flatMap(Bundle.init(path:))
    }
}
