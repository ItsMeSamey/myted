#pragma once
#include "qt_bridge.hpp"
#include <functional>
#include <atomic>
#include <array>
#include <utility>
#include <vector>
class Highlight : public QObject {
    struct Span {
        int start, length;
        QColor color;
    };
    std::shared_ptr<void> cache{syntax_cache_new(), syntax_cache_free};
    struct Result {
        QString language;
        QList<Span> spans;
        bool valid = false;
    };
    struct Delta { int pos, removed; QString inserted; };
    // Mutable only by the one worker, never borrowed by the UI or another
    // worker. Small-document edits transfer just their inserted text.
    struct Source { QString text; };
    std::shared_ptr<Source> mirror=std::make_shared<Source>();
    std::shared_ptr<std::atomic_bool> cancel;
    std::vector<Delta> edits;
    int mirroredUnits=0, queuedUnits=0;
    bool mirrorValid=false;
    void forgetMirror(){mirrorValid=false;edits.clear();queuedUnits=0;}
    void cancelJob(){if(cancel)cancel->store(true,std::memory_order_relaxed);forgetMirror();}
    // Only call after the worker has finished; no live parser is borrowed.
    // Keep accepted spans and painted QTextLayout formats for instant return,
    // but release both source copies and all per-tab parser working memory.
    void releaseHiddenCache(){
        mirror->text.clear();forgetMirror();syntax_cache_release_hidden(cache.get());
    }
    QPointer<QTextDocument> doc;
    QPlainTextEdit *editor;
    QTextDocument *document() const { return doc; }
    QList<Span> spans;
    QTimer timer, formatting;
    QFutureWatcher<Result> worker;
    quint64 generation = 0, running = 0, formatGeneration = 0;
    QByteArray runningSource, languageSource;
    bool languageSourceValid=false;
    std::function<QPair<int,int>()> paintRange;
    // Exceptional shared viewport windows only: at most four disjoint
    // ranges, at most 32K UTF-16 units in total, independent of file size.
    using Window=QPair<int,int>;
    using Positions=std::array<int,4>;
    std::function<int(Positions&)> giantPositions;
    struct WindowPlan{
        std::array<Window,4> ranges{};
        size_t used=0;
        auto begin(){return ranges.begin();}
        auto end(){return begin()+used;}
        auto begin()const{return ranges.begin();}
        auto end()const{return begin()+used;}
        bool empty()const{return used==0;}
        size_t size()const{return used;}
        void clear(){used=0;}
        void resize(size_t n){used=qMin(n,used);}
        void push_back(Window w){if(used<ranges.size())ranges[used++]=w;}
        Window& operator[](size_t n){return ranges[n];}
        const Window& front()const{return ranges.front();}
        Window& back(){return ranges[used-1];}
        bool operator==(const WindowPlan &w)const{return used==w.used&&std::equal(begin(),end(),w.begin());}
    };
    WindowPlan requestedMulti,coveredMulti,formatMulti;
    size_t formatMultiIndex=0;
    WindowPlan multiWindows(const Positions &positions,int count) const {
        WindowPlan windows;
        if(!doc||count<2||count>int(positions.size()))return windows;
        const int units=doc->characterCount()-1, budget=32768/count;
        for(int i=0;i<count;++i){
            const int anchor=qBound(0,positions[i],units);
            const auto block=doc->findBlock(anchor);
            // Quantise to prevent resubmission on every pixel. Allocate
            // leading context while keeping the actual anchor well inside.
            const int stride=budget/4;
            int start=qMax(0,(anchor/stride)*stride-stride);
            if(block.isValid()&&start<block.position()&&anchor-block.position()<stride)
                start=block.position();
            const int end=int(qMin(qint64(units),qint64(start)+budget));
            if(start<end)windows.push_back({start,end});
        }
        std::sort(windows.begin(),windows.end());
        size_t n=0;
        for(const auto &w:windows){
            if(n&&w.first<=windows[n-1].second)
                windows[n-1].second=qMax(windows[n-1].second,w.second);
            else windows[n++]=w;
        }
        windows.resize(n);
        return windows;
    }
    bool pending = false;
    bool presented=true, deferredRefresh=false, deferredSlice=false;
    // One queued dispatch per event turn. While a job owns the cache,
    // its completion schedules exactly the newest generation. Do not
    // cancel a normal warm edit on every key or rapid typing starves.
    void queueRefresh(){
        if(!presented){deferredRefresh=true;return;}
        if(!pending&&!timer.isActive())timer.start(0);
    }
    void invalidate(){
        ++generation;formatting.stop();deferredSlice=false;
        remainingCount=0;formatMulti.clear();formatMultiIndex=0;
        queueRefresh();
    }
    int requestedStart = 0, runningStart = 0, coveredStart = -1, coveredEnd = -1;
    // Ordinary ranged highlighting keeps the same logical suffix across
    // local edits. A fixed absolute 32K end discards one trailing character
    // per insertion, defeating the Rust parser's exact suffix convergence.
    // Start at 28K with edit headroom; never admit more than 32K UTF-16 units.
    struct OrdinaryWindow{
        int start=-1,end=-1;
        static constexpr int initial=28*1024,limit=32*1024;
        void clear(){start=end=-1;}
        // requestedStart is the viewport anchor minus 8192. The normal
        // viewport reuse guard needs another 8192 beyond that anchor.
        // Account for a block-start snap before requestedStart, not merely
        // a minimum length measured from the earlier running start.
        static int requiredEnd(int requested,int units){
            return int(qMin<qint64>(units,qint64(requested)+16384+1));
        }
        bool valid(int expectedStart,int requested,int units)const{
            return start>=0&&start==expectedStart&&end>start&&end<=units&&
                end-start<=limit&&end>=requiredEnd(requested,units);
        }
        static int initialEnd(QTextDocument *doc,int start,int requested,int units){
            int end=int(qMin<qint64>(units,qint64(start)+initial));
            if(end<units){
                const auto tail=doc->findBlock(end);
                // Complete a trailing line only if the aligned endpoint
                // still contains the requested viewport and reuse margin.
                if(tail.isValid()&&tail.position()>=requiredEnd(requested,units))
                    end=tail.position();
            }
            return end;
        }
        void edit(int pos,int removed,int added,int units){
            if(start<0)return;
            const qint64 oldUnits=qint64(units)+removed-added;
            const qint64 last=qint64(pos)+removed,delta=qint64(added)-removed;
            if(pos<0||removed<0||added<0||removed>16384||added>16384||
               pos>units||added>units-pos||oldUnits<0||end>oldUnits||last>oldUnits){clear();return;}
            qint64 nextStart=start,nextEnd=end;
            if(last<=start&&pos<start){nextStart+=delta;nextEnd+=delta;}
            else if(pos>=end)return;
            else if(pos>start&&last<=end)nextEnd+=delta;
            else {clear();return;} // edit intersects a window boundary
            if(nextStart<0||nextEnd<=nextStart||nextEnd>units||nextEnd-nextStart>limit){
                clear();return;
            }
            start=int(nextStart);end=int(nextEnd);
        }
    } ordinaryWindow;
    int nextBlock = 0;
    std::array<QPair<int,int>,2> remaining{};
    int remainingCount=0, sliceEnd=-1;
    void beginFormatting(){
        remainingCount=0;sliceEnd=coveredEnd;nextBlock=coveredStart;
        formatMulti.clear();formatMultiIndex=0;
        if(!doc||!presented||coveredEnd<=coveredStart)return;
        if(!coveredMulti.empty()){
            // Process each actual block exactly once. Multiple disjoint
            // windows from one giant block share one setFormats operation;
            // no walk across intervening (potentially huge) document gaps.
            for(const auto &w:coveredMulti){
                const auto first=doc->findBlock(w.first),last=doc->findBlock(w.second-1);
                if(!first.isValid()||!last.isValid())continue;
                Window blocks{first.position(),last.position()+last.length()};
                if(!formatMulti.empty()&&blocks.first<=formatMulti.back().second)
                    formatMulti.back().second=qMax(formatMulti.back().second,blocks.second);
                else formatMulti.push_back(blocks);
            }
            if(formatMulti.empty()){nextBlock=coveredEnd;sliceEnd=-1;return;}
            nextBlock=formatMulti.front().first;sliceEnd=formatMulti.front().second;
            return;
        }
        // Finish the visible blocks first, then leading/trailing context.
        // Boundaries are whole Qt blocks, not arbitrary UTF-16 cuts.
        auto visible=paintRange?paintRange():QPair<int,int>{0,doc->characterCount()};
        if(visible.second<=coveredStart||visible.first>=coveredEnd)return;
        auto first=doc->findBlock(qMax(coveredStart,visible.first));
        auto last=doc->findBlock(qMin(coveredEnd-1,visible.second-1));
        if(!first.isValid()||!last.isValid())return;
        const int begin=qMax(coveredStart,first.position());
        const int end=qMin(coveredEnd,last.position()+last.length());
        if(begin>=end)return;
        if(coveredStart<begin)remaining[remainingCount++]={coveredStart,begin};
        if(end<coveredEnd)remaining[remainingCount++]={end,coveredEnd};
        nextBlock=begin;sliceEnd=end;
    }
    bool advanceFormatting(){
        if(!formatMulti.empty()){
            if(++formatMultiIndex<formatMulti.size()){
                const auto &w=formatMulti[formatMultiIndex];
                nextBlock=w.first;sliceEnd=w.second;return true;
            }
            formatMulti.clear();formatMultiIndex=0;nextBlock=coveredEnd;sliceEnd=-1;
            return false;
        }
        if(remainingCount==0){nextBlock=coveredEnd;sliceEnd=-1;return false;}
        const auto range=remaining[0];
        if(--remainingCount)remaining[0]=remaining[1];
        nextBlock=range.first;sliceEnd=range.second;return true;
    }
    bool windowed() const { return doc->characterCount() > 65536 || doc->blockCount() > 2048; }
    bool formatSlice() {
        if (!doc || pending || formatGeneration != generation)
            return false;
        if(!presented){deferredSlice=true;return false;}
        deferredSlice=false;
        if(!coveredMulti.empty()&&sliceEnd<0&&nextBlock>=coveredEnd)return false;
        bool repaint = false, rangeKnown = false;
        QPair<int,int> visible;
        QElapsedTimer budget;
        budget.start();
        const int limit=sliceEnd<0?coveredEnd:sliceEnd;
        auto block = doc->findBlock(nextBlock);
        while (block.isValid() && block.position() < limit) {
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
            if (block.isValid() && block.position() < limit && budget.nsecsElapsed() > 1500000) {
                nextBlock = block.position();
                formatting.start(1);
                break;
            }
        }
        if(!formatting.isActive()){
            // A visible slice never waits behind the context. Yield before
            // processing the remaining blocks, even if there is spare budget.
            if(advanceFormatting())formatting.start(1);
        }
        if (repaint) editor->viewport()->update();
        return repaint;
    }

public:
    bool visualWorkPending()const{return deferredRefresh||deferredSlice||timer.isActive()||formatting.isActive();}
    bool visualTimerActive()const{return timer.isActive()||formatting.isActive();}
    // Native fixture observes accepted generation, not merely a timer or
    // Qt's inherited color on a newly inserted character.
    bool revisionStyled()const{return !pending&&formatGeneration==generation;}
    bool viewportWindowed()const{return doc&&windowed();}
    int multiViewportUnits()const{
        int units=0;for(const auto &w:coveredMulti)units+=w.second-w.first;return units;
    }
    QPair<int,int> ordinarySnapshotBounds()const{return {ordinaryWindow.start,ordinaryWindow.end};}
    static bool verifyOrdinaryWindowBoundary(){
        QTextDocument doc;
        // The anchor is 16K after the snapped block start; the next block
        // also starts there and extends across the initial 28K endpoint.
        const int requested=8192,anchor=requested+8192;
        doc.setPlainText(QString(8192,'a')+'\n'+QString(8190,'b')+'\n'+
                         QString(16000,'c')+'\n'+QString(16000,'d')+'\n'+QString(16000,'e'));
        const int start=doc.findBlock(requested).position(),units=doc.characterCount()-1;
        if(start!=0||doc.findBlock(OrdinaryWindow::initial).position()!=anchor)return false;
        OrdinaryWindow range{start,OrdinaryWindow::initialEnd(&doc,start,requested,units)};
        if(!range.valid(start,requested,units)||range.end<=anchor+8192||
           range.end-start>OrdinaryWindow::limit)return false;
        // A deletion inside a tracked window can exhaust the reuse margin.
        // Recenter instead of repeatedly accepting the same undersized range.
        QTextCursor edit(&doc);edit.setPosition(20000);
        edit.setPosition(25000,QTextCursor::KeepAnchor);edit.removeSelectedText();
        const int smaller=doc.characterCount()-1;
        range.edit(20000,5000,0,smaller);
        if(range.valid(start,requested,smaller))return false;
        range={start,OrdinaryWindow::initialEnd(&doc,start,requested,smaller)};
        if(!range.valid(start,requested,smaller)||range.end<=anchor+8192||
           range.end-start>OrdinaryWindow::limit)return false;
        // At EOF no trailing margin is needed; the normal guard already
        // admits the exact end of document.
        OrdinaryWindow eof{0,20000};
        return eof.valid(0,requested,20000);
    }
    void setPresented(bool show){
        if(presented==show)return;
        presented=show;
        if(!presented){
            deferredRefresh|=timer.isActive()||pending;deferredSlice|=formatting.isActive();
            timer.stop();formatting.stop();
            if(pending)cancelJob();
            else releaseHiddenCache();
            return;
        }
        if(deferredRefresh)queueRefresh();
        else if(deferredSlice){beginFormatting();formatSlice();}
    }
    void setPaintRange(std::function<QPair<int,int>()> query) { paintRange=std::move(query); }
    void setGiantPositions(std::function<int(Positions&)> query){giantPositions=std::move(query);}
    QString path, overrideLanguage, language = "Plain Text";

    bool dark = true;
    Highlight(QPlainTextEdit *e) : QObject(e), doc(e->document()), editor(e) {
        formatting.setSingleShot(true);
        connect(&formatting, &QTimer::timeout, this, [this] { formatSlice(); });
        timer.setSingleShot(true);
        connect(&timer, &QTimer::timeout, this, [this] { dispatch(); });
        watchDocument(doc);
        connect(&worker, &QFutureWatcher<Result>::finished, this, [this] {
            pending = false;
            auto result=worker.result();
            cancel.reset();
            if(!presented)releaseHiddenCache();
            if (result.valid && running == generation && doc) {
                language = std::move(result.language);
                languageSource = runningSource;languageSourceValid=true;
                spans = std::move(result.spans);
                formatGeneration = generation;
                beginFormatting();
                formatSlice();
            } else if(doc)queueRefresh();
        });
        queueRefresh();
    }
    ~Highlight() override { cancelJob(); }
    void setDocument(QTextDocument *d) {
        if (doc)
            disconnect(doc, nullptr, this, nullptr);
        ++generation;
        cancelJob();timer.stop();formatting.stop();
        remainingCount=0;sliceEnd=-1;
        requestedMulti.clear();coveredMulti.clear();formatMulti.clear();formatMultiIndex=0;
        ordinaryWindow.clear();
        doc = d;
        requestedStart = 0;
        coveredStart = coveredEnd = -1;
        languageSource.clear();languageSourceValid=false;
        deferredRefresh=deferredSlice=false;
        spans.clear();
    }
    void retire() {
        setDocument(nullptr);
        timer.stop();deferredRefresh=deferredSlice=false;
    }
    void watchDocument(QTextDocument *d) {
        const QPointer<QTextDocument> owner(d);
        connect(d, &QTextDocument::contentsChange, this, [this,owner](int pos, int removed, int added) {
            if(!owner||doc!=owner)return;
            if (removed || added) {
                // A small document can be updated with its exact UTF-16
                // splice. QTextDocument sometimes includes its final sentinel
                // in bulk changes; reject those and resnapshot safely.
                const int units=doc->characterCount()-1;
                ordinaryWindow.edit(pos,removed,added,units);
                if(mirrorValid&&!windowed()&&pos>=0&&removed>=0&&added>=0
                   &&pos<=mirroredUnits&&removed<=mirroredUnits-pos
                   &&pos<=units&&added<=units-pos
                   &&qint64(mirroredUnits)-removed+added==units
                   &&edits.size()<64&&added<=16384-queuedUnits){
                    QTextCursor cursor(doc);
                    cursor.setPosition(pos);
                    cursor.setPosition(pos+added,QTextCursor::KeepAnchor);
                    auto inserted=cursor.selectedText().replace(QChar::ParagraphSeparator,'\n')
                        .replace(QChar::LineSeparator,'\n').replace(QChar(0x00a0),' ');
                    if(inserted.size()==added){
                        edits.push_back({pos,removed,std::move(inserted)});
                        queuedUnits+=added;mirroredUnits=units;
                    }else forgetMirror();
                }else forgetMirror();
                // Keep untouched QTextLayout formats in place. Qt adjusts
                // invalidated blocks; only an accepted result can replace
                // foreground ranges, and identical layouts are not repainted.
                if(pos<requestedStart)
                    requestedStart=int(qBound(qint64(0),qMax(qint64(pos),qint64(requestedStart)+added-removed),qint64(units)));
                if(ordinaryWindow.start>=0&&!ordinaryWindow.valid(ordinaryWindow.start,requestedStart,units))
                    ordinaryWindow.clear();
                coveredStart=coveredEnd=-1;
                invalidate();
            }
        });
    }
    void viewportAt(int position) {
        if (!document() || !windowed())
            return;
        if(!requestedMulti.empty()){
            requestedMulti.clear();ordinaryWindow.clear();
            requestedStart=qMax(0,position-8192);
            cancelJob();invalidate();return;
        }
        if (generation == running && position >= coveredStart &&
            (position < coveredEnd - 8192 || coveredEnd == doc->characterCount() - 1))
            return;
        if (position >= requestedStart && qint64(position) < qint64(requestedStart)+16384 && (timer.isActive()||deferredRefresh||pending))
            return;
        requestedStart = qMax(0, position - 8192);
        ordinaryWindow.clear();
        cancelJob();
        invalidate();
    }
    void viewportAtMany(const Positions &positions,int count){
        if(count<2){viewportAt(positions[0]);return;}
        if(!doc||!windowed())return;
        auto windows=multiWindows(positions,count);
        if(windows.empty()){viewportAt(positions[0]);return;}
        if(windows==requestedMulti)return;
        requestedMulti=std::move(windows);
        ordinaryWindow.clear();
        requestedStart=qMax(0,positions[0]-8192);
        cancelJob();invalidate();
    }
    void refresh() {
        if(!document())return;
        cancelJob();
        invalidate();
    }
private:
    bool dispatchMulti(QByteArray source,bool theme){
        if(requestedMulti.empty())return false;
        // Edits can move either giant block. Re-read current native geometry
        // after the event batch, not stale pre-edit integer coordinates.
        if(giantPositions){
            Positions positions{};
            const int count=giantPositions(positions);
            requestedMulti=multiWindows(positions,count);
            if(requestedMulti.empty()){
                requestedStart=qMax(0,positions[0]-8192);
                return false;
            }
        }
        struct Slice{int start;QString text;};
        std::vector<Slice> slices;
        forgetMirror();coveredMulti.clear();
        for(const auto &w:requestedMulti){
            QTextCursor c(doc);c.setPosition(w.first);c.setPosition(w.second,QTextCursor::KeepAnchor);
            auto text=c.selectedText().replace(QChar::ParagraphSeparator,'\n');
            int start=w.first;
            if(!text.isEmpty()&&text.front().isLowSurrogate()){text.remove(0,1);++start;}
            if(!text.isEmpty()&&text.back().isHighSurrogate())text.chop(1);
            if(text.isEmpty())continue;
            coveredMulti.push_back({start,start+int(text.size())});
            slices.push_back({start,std::move(text)});
        }
        if(slices.empty())return false;
        coveredStart=coveredMulti.front().first;coveredEnd=coveredMulti.back().second;
        if(coveredStart>0&&overrideLanguage.isEmpty()&&language!="Plain Text"&&languageSourceValid&&source==languageSource&&!source.toLower().endsWith(".tsv"))
            source=("syntax:"+language).toUtf8();
        running=generation;pending=true;
        cancel=std::make_shared<std::atomic_bool>(false);
        worker.setFuture(QtConcurrent::run([source=std::move(source),slices=std::move(slices),theme,cache=cache,mirror=mirror,token=cancel]() mutable {
            mirror->text.clear();
            const auto cancelled=[](const void *p){return static_cast<const std::atomic_bool*>(p)->load(std::memory_order_relaxed);};
            Result result;
            struct Receiver{Result *result;int start;bool received=false;};
            for(auto &slice:slices){
                if(cancelled(token.get()))return Result{};
                Receiver receiver{&result,slice.start};
                auto receive=[](void *out,const char *language,const SyntaxSpan *spans,size_t count){
                    auto &r=*static_cast<Receiver*>(out);r.received=true;
                    const auto detected=QString::fromUtf8(language);
                    // Plain Text from a small unclassifiable auto slice
                    // is not positive evidence about the other visible rows.
                    if(r.result->language.isEmpty()||(r.result->language=="Plain Text"&&detected!="Plain Text"))
                        r.result->language=detected;
                    for(size_t i=0;i<count;++i)r.result->spans.append({r.start+int(spans[i].start),int(spans[i].length),QColor::fromRgb(int((spans[i].rgb>>16)&255),int((spans[i].rgb>>8)&255),int(spans[i].rgb&255))});
                };
                // Sequential slices share the same per-tab parser; never
                // allocate per-window parsers or submit independent workers.
                QByteArray sliceSource=source;
                if(!result.language.isEmpty()&&result.language!="Plain Text"&&!source.startsWith("syntax:")&&!source.toLower().endsWith(".tsv"))
                    sliceSource=("syntax:"+result.language).toUtf8();
                syntax_batch_utf16(cache.get(),sliceSource.constData(),slice.text.utf16(),size_t(slice.text.size()),theme,token.get(),cancelled,&receiver,receive);
                if(!receiver.received)return Result{};
            }
            if(cancelled(token.get()))return Result{};
            result.valid=true;return result;
        }));
        return true;
    }
    void dispatch() {
        if(!document()||pending)return;
        if(!presented){deferredRefresh=true;return;}
        deferredRefresh=deferredSlice=false;
        formatting.stop();
        remainingCount=0;sliceEnd=-1;
        auto source = (overrideLanguage.isEmpty() ? path : "syntax:" + overrideLanguage).toUtf8();
        runningSource=source;
        bool theme = dark;
        if(dispatchMulti(source,theme))return;
        coveredMulti.clear();
        QString text;
        std::vector<Delta> changes;
        runningStart = 0;
        int length=0;
        const bool ranged=windowed();
        const bool delta=!ranged&&mirrorValid;
        if(ranged){
            forgetMirror();
            const int units=document()->characterCount()-1;
            auto block = document()->findBlock(qBound(0, requestedStart, units));
            runningStart = block.position();
            // Use a bounded window with leading context, even for very long lines.
            if (requestedStart - runningStart > 8192)
                runningStart = qMin(requestedStart, units);
            int end=int(qMin<qint64>(units,qint64(runningStart)+32768));
            const bool ordinary=block.isValid()&&block.length()<=16384;
            if(ordinary){
                if(!ordinaryWindow.valid(runningStart,requestedStart,units))
                    ordinaryWindow={runningStart,OrdinaryWindow::initialEnd(document(),runningStart,requestedStart,units)};
                end=ordinaryWindow.end;
            }else ordinaryWindow.clear();
            QTextCursor c(document());
            c.setPosition(runningStart);
            c.setPosition(end,QTextCursor::KeepAnchor);
            text = c.selectedText().replace(QChar::ParagraphSeparator, '\n');
            if (!text.isEmpty() && text.front().isLowSurrogate()) {
                text.remove(0, 1);
                ++runningStart;
            }
            if (!text.isEmpty() && text.back().isHighSurrogate())
                text.chop(1);
            length=text.size();
            if(ordinary)ordinaryWindow={runningStart,runningStart+length};
        }else{
            ordinaryWindow.clear();
            length=doc->characterCount()-1;
            if(delta)changes.swap(edits);
            else text=document()->toPlainText();
            mirrorValid=true;mirroredUnits=length;queuedUnits=0;
        }
        coveredStart = runningStart;
        coveredEnd = runningStart + length;
        // A distant slice may reuse syntax detected for this same source,
        // not for a previous Save As path or cleared manual language.
        if (runningStart > 0 && overrideLanguage.isEmpty() && language != "Plain Text" && languageSourceValid && source==languageSource)
            source = ("syntax:" + language).toUtf8();

        running = generation;
        pending = true;
        cancel=std::make_shared<std::atomic_bool>(false);
        worker.setFuture(QtConcurrent::run([source, text=std::move(text), changes=std::move(changes), delta, theme, cache=cache, mirror=mirror, token=cancel, start=runningStart]() mutable {
            // Even a cancelled job consumes its exact source changes.
            // New snapshots are always queued after explicit invalidation.
            if(!delta)mirror->text=std::move(text);
            else for(const auto &change:changes)
                mirror->text.replace(change.pos,change.removed,change.inserted);
            auto cancelled=[](const void *p){return static_cast<const std::atomic_bool*>(p)->load(std::memory_order_relaxed);};
            Result result;
            if(cancelled(token.get()))return result;
            auto receive=[](void *out,const char *language, const SyntaxSpan *spans,size_t count){
                auto *r=static_cast<Result*>(out);r->valid=true;r->language=QString::fromUtf8(language);
                r->spans.reserve(qsizetype(count));
                for(size_t i=0;i<count;++i)r->spans.append({int(spans[i].start),int(spans[i].length),QColor::fromRgb(int((spans[i].rgb>>16)&255),int((spans[i].rgb>>8)&255),int(spans[i].rgb&255))});
            };
            syntax_batch_utf16(cache.get(),source.constData(),mirror->text.utf16(),size_t(mirror->text.size()),theme,token.get(),cancelled,&result,receive);
            if(result.valid)for(auto &span:result.spans)span.start+=start;
            return result;
        }));
    }
public:
    bool verifyForegroundRepaintGating() {
        timer.stop(); formatting.stop();
        if (pending) { worker.waitForFinished(); QApplication::processEvents(); }
        timer.stop(); formatting.stop();
        if (!doc || pending) return false;
        const auto first=doc->firstBlock(), far=doc->findBlockByNumber(200);
        if(!first.isValid()||!far.isValid())return false;
        auto apply=[&](QTextBlock block,QColor color){
            ++generation;running=formatGeneration=generation;nextBlock=coveredStart=block.position();
            coveredEnd=block.position()+block.length();remainingCount=0;sliceEnd=-1;spans.clear();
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
        QScopedValueRollback<bool> present(presented,true);
        if(deferredRefresh){timer.stop();dispatch();}
        else if(deferredSlice)formatSlice();
        for (int i = 0; i < 12; ++i) {
            if (pending) {
                worker.waitForFinished();
                QApplication::processEvents();
            }
            if (!pending && formatGeneration == generation) {
                while (formatting.isActive()) {
                    formatting.stop();
                    formatSlice();
                }
                if(!deferredRefresh&&!timer.isActive())return;
            }
            timer.stop();
            dispatch();
        }
    }
};
