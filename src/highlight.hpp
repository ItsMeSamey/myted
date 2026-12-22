#pragma once
#include "qt_bridge.hpp"
class Highlight : public QObject {
    struct Span {
        int start, length;
        QColor color;
    };
    std::shared_ptr<void> cache{syntax_cache_new(), syntax_cache_free};
    struct Result {
        QString language;
        QList<Span> spans;
    };
    QPointer<QTextDocument> doc;
    QPlainTextEdit *editor;
    QTextDocument *document() const { return doc; }
    QList<Span> spans;
    QTimer timer, formatting;
    QFutureWatcher<Result> worker;
    quint64 generation = 0, running = 0;
    bool pending = false;
    int requestedStart = 0, runningStart = 0, coveredStart = -1, coveredEnd = -1;
    int nextBlock = 0;
    bool windowed() const { return doc->characterCount() > 65536 || doc->blockCount() > 2048; }
    void formatSlice() {
        if (!doc || running != generation)
            return;
        QElapsedTimer budget;
        budget.start();
        auto block = doc->findBlock(nextBlock);
        while (block.isValid() && block.position() < coveredEnd) {
            QList<QTextLayout::FormatRange> formats;
            int start = block.position(), end = start + block.length() - 1;
            auto it = std::lower_bound(spans.begin(), spans.end(), start,
                                       [](auto span, int pos) { return span.start + span.length <= pos; });
            for (; it != spans.end() && it->start < end; ++it) {
                int lo = qMax(start, it->start), hi = qMin(end, it->start + it->length);
                if (hi > lo) {
                    QTextCharFormat f;
                    f.setForeground(it->color);
                    formats.append({lo - start, hi - lo, f});
                }
            }

            if (block.layout()->formats() != formats)
                block.layout()->setFormats(formats);
            block = block.next();
            if (block.isValid() && budget.nsecsElapsed() > 1500000) {
                nextBlock = block.position();
                formatting.start(1);
                break;
            }
        }
        editor->viewport()->update();
    }

public:
    QString path, overrideLanguage, language = "Plain Text";

    bool dark = true;
    Highlight(QPlainTextEdit *e) : QObject(e), doc(e->document()), editor(e) {
        formatting.setSingleShot(true);
        connect(&formatting, &QTimer::timeout, this, [this] { formatSlice(); });
        timer.setSingleShot(true);
        timer.setInterval(180);
        connect(&timer, &QTimer::timeout, this, [this] { refresh(); });
        watchDocument(doc);
        connect(&worker, &QFutureWatcher<Result>::finished, this, [this] {
            pending = false;
            if (running == generation && doc) {
                auto result = worker.result();
                language = result.language;
                spans = result.spans;
                nextBlock = coveredStart;
                formatSlice();
            } else if (!timer.isActive())
                timer.start(0);
        });
        timer.start(180);
    }
    void setDocument(QTextDocument *d) {
        if (doc)
            disconnect(doc, nullptr, this, nullptr);
        ++generation;
        doc = d;
        requestedStart = 0;
        coveredStart = coveredEnd = -1;
        spans.clear();
    }
    void watchDocument(QTextDocument *d) {
        connect(d, &QTextDocument::contentsChange, this, [this](int, int removed, int added) {
            if (removed || added) {
                ++generation;
                spans.clear();
                coveredStart = coveredEnd = -1;
                timer.start(180);
            }
        });
    }
    void viewportAt(int position) {
        if (!document() || !windowed())
            return;
        if (generation == running && position >= coveredStart &&
            (position < coveredEnd - 8192 || coveredEnd == doc->characterCount() - 1))
            return;
        if (position >= requestedStart && position < requestedStart + 16384 && timer.isActive())
            return;
        requestedStart = qMax(0, position - 8192);
        ++generation;
        timer.start(80);
    }
    void refresh() {
        timer.stop();
        if (!document())
            return;
        ++generation;
        if (pending)
            return;
        auto source = (overrideLanguage.isEmpty() ? path : "syntax:" + overrideLanguage).toUtf8();
        bool theme = dark;
        QString text;
        runningStart = 0;
        if (windowed()) {
            auto block = document()->findBlock(qBound(0, requestedStart, document()->characterCount() - 1));
            runningStart = block.position();
            // Use a bounded window with leading context, even for very long lines.
            if (requestedStart - runningStart > 8192)
                runningStart = qMin(requestedStart, document()->characterCount() - 1);
            QTextCursor c(document());
            c.setPosition(runningStart);
            c.setPosition(qMin(document()->characterCount() - 1, runningStart + 32768),
                          QTextCursor::KeepAnchor);
            text = c.selectedText().replace(QChar::ParagraphSeparator, '\n');
            if (!text.isEmpty() && text.front().isLowSurrogate()) {
                text.remove(0, 1);
                ++runningStart;
            }
            if (!text.isEmpty() && text.back().isHighSurrogate())
                text.chop(1);
        } else
            text = document()->toPlainText();
        coveredStart = runningStart;
        coveredEnd = runningStart + text.size();
        if (runningStart > 0 && overrideLanguage.isEmpty() && language != "Plain Text")
            source = ("syntax:" + language).toUtf8();

        running = generation;
        pending = true;
        worker.setFuture(QtConcurrent::run([source, text, theme, cache = cache, start = runningStart] {
            auto bytes = text.toUtf8();
            auto json = QJsonDocument::fromJson(
                            take(syntax_cached(cache.get(), source.constData(), bytes.constData(), theme)))
                            .object();
            Result result;
            result.language = json["language"].toString("Plain Text");
            for (auto v : json["spans"].toArray()) {
                auto a = v.toArray();
                result.spans.append({start + a[0].toInt(), a[1].toInt(), QColor(a[2].toString())});
            }
            std::sort(result.spans.begin(), result.spans.end(),
                      [](auto a, auto b) { return a.start < b.start; });
            return result;
        }));
    }
    void waitForHighlight() {
        for (int i = 0; i < 4; ++i) {
            if (pending) {
                worker.waitForFinished();
                QApplication::processEvents();
            }
            if (!pending && running == generation) {
                while (formatting.isActive()) {
                    formatting.stop();
                    formatSlice();
                }
                return;
            }
            timer.stop();
            refresh();
        }
    }
};
