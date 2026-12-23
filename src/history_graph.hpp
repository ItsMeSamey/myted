#pragma once
#include "qt_bridge.hpp"
#include <array>
#include <QGlyphRun>
#include <QRawFont>
#include <limits>
#include <cmath>
#include <functional>

// A history can contain tens of thousands of revisions. Keep compact graph
// records, not scene items, and paint only the portion of the graph exposed.
// Rust owns topology, lane assignment and interval queries; Qt owns only
// presentation and borrows the row view until the next synchronous sync.
class HistoryGraph final : public QAbstractScrollArea {
    std::unique_ptr<void,decltype(&history_graph_free)> graph{history_graph_new(),history_graph_free};
    HistoryGraphView view{nullptr,0,-1,-1,0,0,0};
    QPointer<QObject> owner;
    quint64 epoch=0;
    int lastRows=0,lastEdges=0,lastCrossing=0;
    int rowHeight=29,labelWidth=0;
    bool dark=true;
    struct Glyphs {QRawFont raw;std::array<quint32,128> index{};std::array<QPointF,128> advance{};bool ready=false;qreal baseline=0;};
    std::array<Glyphs,2> glyphs;
    quint64 refreshes=0,paints=0;
    static constexpr int laneWidth=20,left=16,top=18;
    QPointF point(int i) const {return {qreal(left)+qreal(view.rows[size_t(i)].lane)*laneWidth,qreal(top)+qreal(i)*rowHeight};}
    qreal labelX()const{return 18.+qreal(view.lanes)*laneWidth;}
    QString label(int i)const{const auto row=history_graph_label(graph.get(),size_t(i));return QString::fromLatin1(row.bytes,qsizetype(row.len));}
    void prepareGlyphs(){
        QString ascii;ascii.reserve(95);for(int c=32;c<127;++c)ascii.append(QChar(c));
        for(int i=0;i<2;++i){auto &g=glyphs[i];auto f=font();f.setBold(i==1);const QFontMetricsF metrics(f);g.baseline=(metrics.ascent()-metrics.descent())/2;g.ready=false;
            // History labels are ASCII. Monospaced fonts need no per-row
            // shaping; other fonts and missing glyphs retain Qt's exact path.
            if(!QFontInfo(f).fixedPitch())continue;
            g.raw=QRawFont::fromFont(f);
            if(!g.raw.isValid())continue;
            const auto ids=g.raw.glyphIndexesForString(ascii);if(ids.size()!=95||std::any_of(ids.begin(),ids.end(),[](auto id){return id==0;}))continue;
            const auto moves=g.raw.advancesForGlyphIndexes(ids);if(moves.size()!=ids.size())continue;
            for(int c=32;c<127;++c){g.index[c]=ids[c-32];g.advance[c]=moves[c-32];}g.ready=true;
        }
    }
    QFont rowFont(int i)const{auto f=font();f.setBold(i==view.current);return f;}
    QRectF labelRect(int i,const QString& text,const QFont& f)const{
        const QFontMetricsF m(f);return {labelX(),point(i).y()-m.height()/2,m.horizontalAdvance(text),m.height()};
    }
    const QPainterPath &marker(int i)const{
        static const auto active=[] {QPainterPath p;p.moveTo(-5,-7);p.lineTo(6,0);p.lineTo(-5,7);p.closeSubpath();return p;}();
        static const auto regular=[] {QPainterPath p;p.addRoundedRect(QRectF(-4,-4,8,8),1.5,1.5);return p;}();
        return i==view.current?active:regular;
    }
    int limit(qreal n)const{return int(qBound(0.,std::ceil(n),qreal(std::numeric_limits<int>::max())));}
    void ranges(){
        auto *h=horizontalScrollBar(),*v=verticalScrollBar();
        const int w=viewport()->width(),height=viewport()->height();
        const qreal contentW=!view.count?0:labelX()+labelWidth+8;
        const qreal contentH=!view.count?0:point(int(view.count-1)).y()+rowHeight/2.+8;
        h->setPageStep(w);v->setPageStep(height);h->setSingleStep(laneWidth);v->setSingleStep(rowHeight);
        h->setRange(0,limit(contentW-w));v->setRange(0,limit(contentH-height));
    }
    void revealCurrent(){if(view.current<0||size_t(view.current)>=view.count)return;
        auto p=point(view.current);auto *h=horizontalScrollBar(),*v=verticalScrollBar();
        const int x=h->value(),y=v->value();if(p.x()-8<x)h->setValue(limit(p.x()-8));else if(p.x()+8>x+viewport()->width())h->setValue(limit(p.x()+8-viewport()->width()));
        if(p.y()-rowHeight/2.<y)v->setValue(limit(p.y()-rowHeight/2.));else if(p.y()+rowHeight/2.>y+viewport()->height())v->setValue(limit(p.y()+rowHeight/2.-viewport()->height()));
    }
    void recalcFont(){
        const QFontMetrics metrics(font());rowHeight=qMax(29,metrics.height()+8);
        auto sample=QString::number(view.count)+QStringLiteral("   88:88:88  saved");auto bold=font();bold.setBold(true);
        labelWidth=qMax(metrics.horizontalAdvance(sample),QFontMetrics(bold).horizontalAdvance(sample))+8;
    }
protected:
    void resizeEvent(QResizeEvent* event)override{QAbstractScrollArea::resizeEvent(event);ranges();}
    void scrollContentsBy(int dx,int dy)override{viewport()->scroll(dx,dy);}
    void paintEvent(QPaintEvent* event)override{
        ++paints;lastRows=lastEdges=lastCrossing=0;
        QPainter p(viewport());p.setClipRegion(event->region());p.fillRect(event->rect(),palette().base());if(!view.count)return;
        const QPointF origin(horizontalScrollBar()->value(),verticalScrollBar()->value());const QRectF exposed=QRectF(event->rect()).translated(origin).adjusted(-2,-2,2,2);
        p.translate(-origin);p.setRenderHint(QPainter::Antialiasing);
        const int n=int(view.count);const int first=qBound(0,int(std::floor((exposed.top()-top)/rowHeight))-1,n-1),last=qBound(0,int(std::ceil((exposed.bottom()-top)/rowHeight))+1,n-1);
        p.setPen(QPen(palette().color(QPalette::Mid),1.5));p.setBrush(Qt::NoBrush);
        QPainterPath path;
        auto draw=[&](int i){const int parent=view.rows[size_t(i)].parent;if(parent<0)return;const auto a=point(parent),b=point(i);
            if(qMin(a.x(),b.x())>exposed.right()||qMax(a.x(),b.x())<exposed.left()||a.y()>exposed.bottom()||b.y()<exposed.top())return;
            ++lastEdges;if(a.y()<exposed.top()&&b.y()>exposed.bottom())++lastCrossing;if(a.x()==b.x())p.drawLine(a,b);else{path.clear();path.moveTo(a);path.cubicTo(a.x(),b.y()-12,b.x(),a.y()+12,b.x(),b.y());p.drawPath(path);}
        };
        history_graph_visit(graph.get(),first,last,&draw,[](void *context,int i){(*static_cast<decltype(draw)*>(context))(i);});
        p.setPen(Qt::NoPen);const QBrush regular=palette().midlight(),active=palette().highlight();
        for(int i=first;i<=last;++i){++lastRows;auto pt=point(i);if(pt.x()+8>=exposed.left()&&pt.x()-8<=exposed.right()){
            p.setBrush(i==view.current?active:regular);p.translate(pt);p.drawPath(marker(i));p.translate(-pt);
        }}
        if(labelX()+labelWidth>=exposed.left()&&labelX()<=exposed.right()){
            p.setPen(palette().color(QPalette::Text));QGlyphRun runs[2];for(int i=0;i<2;++i)if(glyphs[i].ready)runs[i].setRawFont(glyphs[i].raw);
            std::array<quint32,32> ids;std::array<QPointF,32> offsets;
            for(int i=first;i<=last;++i){const int style=i==view.current?1:0;const auto &g=glyphs[style];const auto row=history_graph_label(graph.get(),size_t(i));const auto *bytes=row.bytes;int count=int(row.len);bool safe=g.ready;QPointF advance;
                if(safe)for(int j=0;j<count;++j){const auto c=static_cast<unsigned char>(bytes[j]);if(c<32||c>=127){safe=false;break;}ids[j]=g.index[c];offsets[j]=advance;advance+=g.advance[c];}
                const auto baseline=QPointF(labelX(),point(i).y()+g.baseline);
                if(safe){runs[style].setRawData(ids.data(),offsets.data(),count);p.drawGlyphRun(baseline,runs[style]);}
                else{p.setFont(rowFont(i));p.drawText(baseline,QString::fromLatin1(bytes,count));}
            }
        }
    }
    void mouseDoubleClickEvent(QMouseEvent *e)override{if(e->button()==Qt::LeftButton){int i=hit(e->position());if(i>=0&&activate){activate(i);e->accept();return;}}QAbstractScrollArea::mouseDoubleClickEvent(e);}
public:
    explicit HistoryGraph(QWidget *parent=nullptr):QAbstractScrollArea(parent){verticalScrollBar()->setObjectName("historyVerticalScrollBar");horizontalScrollBar()->setObjectName("historyHorizontalScrollBar");setViewportMargins(0,0,0,0);viewport()->setAttribute(Qt::WA_OpaquePaintEvent);setFocusPolicy(Qt::StrongFocus);}
    std::function<void(int)> activate;
    void sync(QObject *source,quint64 generation,const void* history,const QFont& f,const QPalette& colors,bool isDark){
        const bool style=font()!=f||palette()!=colors||dark!=isDark;
        const int oldCurrent=view.current;
        view=history_graph_sync(graph.get(),history,owner!=source||epoch!=generation);
        const bool reset=view.flags&GraphReset,appended=view.flags&GraphAppended;
        if(!(view.flags&GraphChanged)&&!style)return;
        ++refreshes;
        if(reset){owner=source;epoch=generation;}
        dark=isDark;const bool fontChanged=font()!=f;if(fontChanged)setFont(f);if(palette()!=colors)setPalette(colors);
        if(reset||fontChanged)prepareGlyphs();
        if(reset||appended||style){recalcFont();ranges();}if(reset||view.current!=oldCurrent)revealCurrent();viewport()->update();
    }
    void clear(){view=history_graph_clear(graph.get());owner.clear();ranges();}
    int hit(QPointF pos)const{if(!view.count)return -1;pos+=QPointF(horizontalScrollBar()->value(),verticalScrollBar()->value());
        const int i=qRound((pos.y()-top)/rowHeight);if(i<0||size_t(i)>=view.count)return -1;
        auto f=rowFont(i);if(labelRect(i,label(i),f).contains(pos)||marker(i).contains(pos-point(i)))return i;return -1;
    }
    size_t count()const{return view.count;}int activeRevision()const{return view.current;}int savedRevision()const{return view.saved;}
    quint64 rowsImported()const{return view.imported;}quint64 refreshCount()const{return refreshes;}quint64 paintCount()const{return paints;}int paintedRows()const{return lastRows;}int paintedEdges()const{return lastEdges;}int crossingEdges()const{return lastCrossing;}
    QPointF viewportPoint(int i)const{return point(i)-QPointF(horizontalScrollBar()->value(),verticalScrollBar()->value());}
    int parentRow(int i)const{return view.rows[size_t(i)].parent;}
    QPointF worldPoint(int i)const{return point(i);}
    QString rowLabel(int i)const{return label(i);}
    qreal labelsLeft()const{return labelX();}
};
