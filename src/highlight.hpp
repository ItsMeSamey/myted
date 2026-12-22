#pragma once
#include "qt_bridge.hpp"
class Highlight : public QSyntaxHighlighter {
    struct Span {
        int start, length;
        QColor color;
    };
    std::shared_ptr<void> cache{syntax_cache_new(), syntax_cache_free};
    QList<Span> spans;
    int appliedStart = 0, appliedEnd = 0;
    QTimer timer;
    QFutureWatcher<QByteArray> worker;
    quint64 generation = 0, running = 0;
    bool pending = false;
    int requestedStart = 0, runningStart = 0, coveredStart = -1, coveredEnd = -1;
    void applyResult(const QByteArray &bytes) {
        auto result = QJsonDocument::fromJson(bytes).object();
        spans.clear();
        language = result["language"].toString("Plain Text");
        for (auto v : result["spans"].toArray()) {
            auto a = v.toArray();
            spans.append({runningStart + a[0].toInt(), a[1].toInt(), QColor(a[2].toString())});
        }
        std::sort(spans.begin(), spans.end(), [](auto a, auto b) { return a.start < b.start; });
        if (document()->characterCount() > 8 * 1024 * 1024) {
            auto update = [this](int a, int b) {
                if (b <= a)
                    return;
                for (auto block = document()->findBlock(a); block.isValid() && block.position() < b;
                     block = block.next()) {
                    QList<QTextLayout::FormatRange> formats;
                    int start = block.position(), end = start + block.length() - 1;
                    auto it = std::lower_bound(spans.begin(), spans.end(), start, [](auto span, int pos) {
                        return span.start + span.length <= pos;
                    });
                    for (; it != spans.end() && it->start < end; ++it) {
                        int lo = qMax(start, it->start), hi = qMin(end, it->start + it->length);
                        if (hi > lo) {
                            QTextCharFormat f;
                            f.setForeground(it->color);
                            formats.append({lo - start, hi - lo, f});
                        }
                    }
                    block.layout()->setFormats(formats);
                }
                document()->markContentsDirty(a, b - a);
            };
            update(appliedStart, appliedEnd);
            update(coveredStart, coveredEnd);
            appliedStart = coveredStart;
            appliedEnd = coveredEnd;
        } else
            rehighlight();
        if (changed)
            changed();
    }

public:
    QString path, overrideLanguage, language = "Plain Text";
    std::function<void()> changed;
    bool dark = true;
    Highlight(QTextDocument *d) : QSyntaxHighlighter(d) {
        timer.setSingleShot(true);
        timer.setInterval(180);
        connect(&timer, &QTimer::timeout, this, [this] { refresh(); });
        watchDocument(d);
        connect(&worker, &QFutureWatcher<QByteArray>::finished, this, [this] {
            pending = false;
            if (running == generation)
                applyResult(worker.result());
            else if (!timer.isActive())
                timer.start(0);
        });
        timer.start();
    }
    void watchDocument(QTextDocument *d) {
        connect(d, &QTextDocument::contentsChange, this, [this](int, int removed, int added) {
            if (removed || added) {
                ++generation;
                spans.clear();
                coveredStart = coveredEnd = -1;
                timer.start();
            }
        });
    }
    void viewportAt(int position) {
        if (!document() || document()->characterCount() <= 8 * 1024 * 1024)
            return;
        if (position >= coveredStart && position < coveredEnd - 65536)
            return;
        if (position >= requestedStart && position < requestedStart + 65536 && timer.isActive())
            return;
        requestedStart = qMax(0, position - 65536);
        ++generation;
        timer.start(80);
    }
    void refresh() {
        if (!document())
            return;
        ++generation;
        if (pending)
            return;
        auto source = (overrideLanguage.isEmpty() ? path : "syntax:" + overrideLanguage).toUtf8();
        bool theme = dark;
        QString text;
        runningStart = 0;
        if (document()->characterCount() > 8 * 1024 * 1024) {
            auto block = document()->findBlock(qBound(0, requestedStart, document()->characterCount() - 1));
            runningStart = block.position();
            // Use a bounded window with leading context, even for very long lines.
            if (requestedStart - runningStart > 65536)
                runningStart = requestedStart;
            QTextCursor c(document());
            c.setPosition(runningStart);
            c.setPosition(qMin(document()->characterCount() - 1, runningStart + 512 * 1024),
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
        auto bytes = text.toUtf8();
        running = generation;
        pending = true;
        worker.setFuture(QtConcurrent::run([source, bytes, theme, cache = cache] {
            return take(syntax_cached(cache.get(), source.constData(), bytes.constData(), theme));
        }));
    }
    void waitForHighlight() {
        for (int i = 0; i < 4; ++i) {
            if (pending) {
                worker.waitForFinished();
                QApplication::processEvents();
            }
            if (!pending && running == generation)
                return;
            timer.stop();
            refresh();
        }
    }
    void highlightBlock(const QString &s) override {
        int start = currentBlock().position(), end = start + s.size();
        auto it = std::lower_bound(spans.begin(), spans.end(), start,
                                   [](auto a, int b) { return a.start + a.length <= b; });
        for (; it != spans.end() && it->start < end; ++it) {
            int a = qMax(start, it->start), b = qMin(end, it->start + it->length);
            if (b > a)
                setFormat(a - start, b - a, it->color);
        }
    }
};
