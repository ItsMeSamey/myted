#pragma once
#include "qt_bridge.hpp"
#include <functional>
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
    quint64 generation = 0, running = 0, formatGeneration = 0;
    std::function<QPair<int,int>()> paintRange;
    bool pending = false;
    bool presented=true, deferredRefresh=false, deferredSlice=false, frameReady=false;
    std::function<bool()> requestFrame;
    void queueRefresh(int delay){if(presented)timer.start(delay);else deferredRefresh=true;}
    bool permitFrame(){
        if(!presented)return false;
        return frameReady||!requestFrame||!requestFrame();
    }
    int requestedStart = 0, runningStart = 0, coveredStart = -1, coveredEnd = -1;
    int nextBlock = 0;
    bool windowed() const { return doc->characterCount() > 65536 || doc->blockCount() > 2048; }
    bool formatSlice() {
        if (!doc || pending || formatGeneration != generation)
            return false;
        if(!permitFrame()){deferredSlice=true;return false;}
        deferredSlice=false;
        bool repaint = false, rangeKnown = false;
        QPair<int,int> visible;
        QElapsedTimer budget;
        budget.start();
        auto block = doc->findBlock(nextBlock);
        while (block.isValid() && block.position() < coveredEnd) {
            const int start = block.position(), end = start + block.length() - 1;
            const auto first = std::lower_bound(spans.begin(), spans.end(), start,
                                       [](const auto &span, int pos) { return span.start + span.length <= pos; });
            auto *layout=block.layout();
            // Most overlapping syntax windows produce identical foreground
            // ranges. Compare directly before constructing replacement formats.
            bool same=true;qsizetype j=0;const auto old=layout?layout->formats():QList<QTextLayout::FormatRange>{};
            for(auto it=first;it!=spans.end()&&it->start<end;++it){int lo=qMax(start,it->start),hi=qMin(end,it->start+it->length);if(hi<=lo)continue;
                if(j>=old.size()){same=false;break;}
                const auto &f=old[j++];const auto brush=f.format.foreground();
                if(f.start!=lo-start||f.length!=hi-lo||f.format.propertyCount()!=1||!f.format.hasProperty(QTextFormat::ForegroundBrush)||brush.style()!=Qt::SolidPattern||brush.color()!=it->color||!brush.transform().isIdentity()){same=false;break;}
            }
            if(layout&&(!same||j!=old.size())) {
                QList<QTextLayout::FormatRange> formats;
                for(auto it=first;it!=spans.end()&&it->start<end;++it){int lo=qMax(start,it->start),hi=qMin(end,it->start+it->length);if(hi>lo){QTextCharFormat f;f.setForeground(it->color);formats.append({lo-start,hi-lo,f});}}
                // These formats affect only foreground color, not geometry.
                // Lazily determine the visible block interval only on change.
                if (!repaint && block.isVisible()) {
                    if (!rangeKnown) {
                        visible = paintRange ? paintRange() : QPair<int,int>{0, doc->characterCount()};
                        rangeKnown = true;
                    }
                    repaint = visible.first < visible.second
                        && start < visible.second && start + block.length() > visible.first;
                }
                layout->setFormats(formats);
            }
            block = block.next();
            if (block.isValid() && block.position() < coveredEnd && budget.nsecsElapsed() > 1500000) {
                nextBlock = block.position();
                formatting.start(1);
                break;
            }
        }
        if(!formatting.isActive())nextBlock=coveredEnd;
        if (repaint) editor->viewport()->update();
        return repaint;
    }

public:
    void setFrameRequest(std::function<bool()> request){requestFrame=std::move(request);}
    bool visualWorkPending()const{return deferredRefresh||deferredSlice||timer.isActive()||formatting.isActive();}
    bool visualTimerActive()const{return timer.isActive()||formatting.isActive();}
    void setPresented(bool show){
        if(presented==show)return;
        presented=show;
        if(!presented){
            deferredRefresh|=timer.isActive();deferredSlice|=formatting.isActive();
            timer.stop();formatting.stop();return;
        }
        if(deferredRefresh)refresh();
        else if(deferredSlice)formatSlice();
    }
    void frameAvailable(){
        if(!presented)return;
        QScopedValueRollback<bool> permit(frameReady,true);
        if(deferredRefresh)refresh();
        else if(deferredSlice)formatSlice();
    }
    void setPaintRange(std::function<QPair<int,int>()> query) { paintRange=std::move(query); }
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
                formatGeneration = generation;
                nextBlock = coveredStart;
                formatSlice();
            } else if (doc && !timer.isActive())
                queueRefresh(0);
        });
        queueRefresh(180);
    }
    void setDocument(QTextDocument *d) {
        if (doc)
            disconnect(doc, nullptr, this, nullptr);
        ++generation;
        formatting.stop();
        doc = d;
        requestedStart = 0;
        coveredStart = coveredEnd = -1;
        deferredSlice=false;
        spans.clear();
    }
    void retire() {
        setDocument(nullptr);
        timer.stop();deferredRefresh=deferredSlice=false;
        requestFrame={};
    }
    void watchDocument(QTextDocument *d) {
        const QPointer<QTextDocument> owner(d);
        connect(d, &QTextDocument::contentsChange, this, [this,owner](int, int removed, int added) {
            if(!owner||doc!=owner)return;
            if (removed || added) {
                ++generation;
                formatting.stop();
                spans.clear();
                coveredStart = coveredEnd = -1;
                queueRefresh(180);
            }
        });
    }
    void viewportAt(int position) {
        if (!document() || !windowed())
            return;
        if (generation == running && position >= coveredStart &&
            (position < coveredEnd - 8192 || coveredEnd == doc->characterCount() - 1))
            return;
        if (position >= requestedStart && position < requestedStart + 16384 && (timer.isActive()||deferredRefresh))
            return;
        requestedStart = qMax(0, position - 8192);
        ++generation;
        formatting.stop();
        queueRefresh(80);
    }
    void refresh() {
        timer.stop();
        formatting.stop();
        if (!document())
            return;
        ++generation;
        if(!permitFrame()){deferredRefresh=true;deferredSlice=false;return;}
        deferredRefresh=deferredSlice=false;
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
    bool verifyForegroundRepaintGating() {
        timer.stop(); formatting.stop();
        if (pending) { worker.waitForFinished(); QApplication::processEvents(); }
        timer.stop(); formatting.stop();
        if (!doc || pending) return false;
        const auto first=doc->firstBlock(), far=doc->findBlockByNumber(200);
        if(!first.isValid()||!far.isValid())return false;
        auto apply=[&](QTextBlock block,QColor color){
            ++generation;running=formatGeneration=generation;nextBlock=coveredStart=block.position();
            coveredEnd=block.position()+block.length();spans.clear();
            if(color.isValid())spans.append({block.position(),1,color});
            return formatSlice();
        };
        if(!apply(first,QColor(222,33,111)) || apply(first,QColor(222,33,111))) return false;
        if(!apply(first,QColor()) || !first.layout()->formats().isEmpty()) return false;
        if(apply(far,QColor(11,222,52)) || far.layout()->formats().isEmpty()) return false;
        if(apply(far,QColor()) || !far.layout()->formats().isEmpty()) return false;
        QTextCursor cursor(far);editor->setTextCursor(cursor);editor->ensureCursorVisible();
        if(!apply(far,QColor(31,42,231)))return false;
        // A launched newer worker must never reapply stale accepted spans.
        ++generation;running=generation;
        if(formatSlice())return false;
        editor->hide();setPresented(false);
        const auto hiddenFormats=far.layout()->formats();
        if(apply(far,QColor(66,42,199))||far.layout()->formats()!=hiddenFormats||visualTimerActive())return false;
        setPresented(true);
        if(far.layout()->formats()==hiddenFormats)return false;
        return true;
    }
    void waitForHighlight() {
        QScopedValueRollback<bool> present(presented,true), permit(frameReady,true);
        if(deferredRefresh)refresh();else if(deferredSlice)formatSlice();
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
