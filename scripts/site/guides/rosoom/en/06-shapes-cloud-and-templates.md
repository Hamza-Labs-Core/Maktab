# Shape library, cloud icons, layers and pages

## All shapes

1. Choose **All shapes** in the library pane.
2. Type in **Search shapes**. Search works in English and Arabic.
3. Click a shape to add it to the active layer, or drag it to its place on the canvas. See [Draw and connect](03-draw-and-connect.md#add-a-shape).

On a touch screen, hold the shape briefly or move your finger sideways to drag it. A stroke up or down scrolls the list. Cloud icons work the same way.

The shapes are in groups, such as **General**, **Arrows**, **Basic**, **Flowchart**, **Callouts** and **UML**. They are the shapes of draw.io and open there unchanged. Type the name of a group to see its shapes.

With the keyboard, use <kbd>↑</kbd> and <kbd>↓</kbd> in the search field and press <kbd>Enter</kbd> to add the result. The six shapes you used most recently are listed first under **Recent**. When nothing matches, choose **Clear search**. To go back, press <kbd>Esc</kbd> or choose **Close library**.

## Tables

A table shows an entity of a database: a name, and a row for each field with its key, its name and its type. Tables from draw.io work the same way, and draw.io can edit the tables you save.

To add one, choose **All shapes**, search for **Table** and click it or drag it onto the canvas.

- Click the table to select it, click again for the row under the pointer, and once more for the cell. <kbd>Esc</kbd> goes back one step.
- Double-click a cell to write in it, or select the cell and type. <kbd>Enter</kbd> finishes. <kbd>Tab</kbd> finishes and goes to the next cell.
- With a row or a cell selected, choose **Add row**, **Remove row**, **Move row up** or **Move row down** in the inspector. The table grows and shrinks with its rows.
- Drag a selected row to another place in its table.
- To copy a row, select it and press <kbd>Ctrl+C</kbd>, then select a row in this or another table with as many columns and press <kbd>Ctrl+V</kbd>. The copy goes below the selected row. In a selected cell, <kbd>Ctrl+V</kbd> puts the copied text in the cell. You can also hold <kbd>Alt</kbd> and drag a row to copy it.
- When you remove a row, the lines connected to it are removed too. Undo brings them back.
- Drag a handle of the table to resize it with its rows and columns. With a row selected, drag its handle to change its height.

To connect two tables from row to row, choose the **Connect** tool and drag from a row to a row of the other table. The line moves with its row. For the usual ends, such as **Exactly one** and **Zero or more**, see [Draw and connect](03-draw-and-connect.md).

With the keyboard, press <kbd>Enter</kbd> to go into a selected table and into its row. The arrow keys move between cells. The other keys are under [Keyboard shortcuts](09-keyboard-shortcuts.md#in-a-table).

## Pools and lanes

A pool shows who does what: each lane belongs to a person or a department and holds their steps. Pools from draw.io work the same way, and draw.io can edit the pools you save.

To add one, choose **All shapes**, search for **lanes**, and click **Horizontal lanes** or **Vertical lanes**, or drag it onto the canvas. It starts with three lanes.

- Drag a shape onto a lane. The lane that takes it is marked, and from then on the shape moves with it. Drag the shape off the pool to take it out.
- Click the pool to select it, and click again for the lane under the pointer. <kbd>Esc</kbd> goes back to the pool. Change the names under **Label** in the inspector.
- A lane can hold a pool with its own lanes. Each click then goes one step further in.
- With the pool or a lane selected, choose **Add lane**. With a lane selected, choose **Remove lane** or one of the **Move lane** buttons. Removing a lane also removes the shapes in it.
- Drag a selected lane to another place in its pool. Its shapes go along.
- To copy a lane with its shapes, press <kbd>Ctrl+D</kbd>, or copy it and paste it with a lane of the same kind selected. You can also hold <kbd>Alt</kbd> and drag it.
- When you remove a lane, the lines connected to its shapes are removed too. Undo brings everything back.
- You can remove the last lane too. The pool stays, and **Add lane** puts a new lane in it. This does not work yet for a pool that lies in a lane of another pool.
- In some draw.io files, a shape lies in the pool but not in a lane. It stays in front of the lanes and moves with the lane under it. A locked one stays where it is. If it fills the pool like a lane, it keeps its place among the lanes.
- Drag a handle of a lane or of the pool to resize it. The other lanes make room. A lane does not get smaller than the shapes in it.

The keys are under [Keyboard shortcuts](09-keyboard-shortcuts.md#in-a-pool).

## Cloud icons

1. Choose **Cloud** in the library pane.
2. Type in **Search cloud icons**, or choose a provider: **Kubernetes**, **AWS**, **Azure**, **Google Cloud**, **Microsoft**, **Oracle**, **Cisco** or **Other**.
3. Click an icon to place it on the active layer, or drag it to its place on the canvas.

To get a provider's official icon set, choose **Get the official … set**. A window shows the provider's terms.

- Choose **I agree, download** to download the set to this computer.
- Choose **Use a downloaded file** or **Choose a file…** to use a `.zip` file you already have.
- **Read the full terms** opens the provider's page in your browser.
- Later, the same window offers **Load saved** and **Remove set**.

## Pictures

Choose **Insert picture** in the library pane and pick one or more files, drag them from a folder onto the canvas, or paste a copied picture. Rosoom takes PNG, JPEG, GIF, WebP, BMP and SVG.

- The picture is stored in the diagram, so the file can be moved or deleted afterwards.
- A large photo is made smaller, to at most 2048 pixels on its longer side. The place and the camera written in a photo are left out.
- Notes, names and scripts in the other kinds of picture are left out too.
- An SVG with masks, filters or pictures inside becomes a sharp picture of fixed size. If parts of an SVG cannot be read, Rosoom says so: save it as PNG and insert that.
- On Windows, a dropped picture lands where you let go. On a Mac and on Linux, it lands in the middle of the view.
- Of a moving GIF, the first picture shows.

### Crop

1. Select the picture and choose **Crop** in the inspector. All of the picture shows, with the hidden part dark.
2. Drag the handles to choose what stays, or drag inside to move that part.
3. Press <kbd>Enter</kbd>, choose **Apply crop**, or click beside the picture. <kbd>Esc</kbd> leaves it as it was.

With the keyboard, the arrow keys move the part that stays, and <kbd>Shift</kbd> with an arrow key changes its size.

Nothing is cut away for good: **Reset crop** brings all of the picture back. That also means that the hidden part is still in the file, for anyone you send it to.

Logos cannot be cropped.

## Layers

Under **Layers** in the library pane:

- Choose **Add layer** to add a layer.
- Click a layer to make it the active layer. New shapes go there.
- Double-click a layer name, or select it and press <kbd>F2</kbd>, to rename it.
- Choose **Hide layer** or **Show layer**.
- Choose **Lock layer** or **Unlock layer**. A locked layer cannot be changed.

## Pages

1. Choose **Pages** in the library pane. The list shows every page.
2. Click a page to open it.
3. Choose **New page** to add a page at the end, or **Delete page** to remove the open page. Rosoom does not ask first. Press <kbd>Ctrl+Z</kbd> to bring the page back.

A diagram has at least one page and at most 64.

## Run a command by name

Press <kbd>Ctrl+K</kbd>. The command field also has **Insert rounded rectangle**, **Insert cylinder**, **Insert parallelogram**, **Add page**, **Delete current page**, **Show or hide grid** and more.
