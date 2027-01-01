# Shape library, cloud icons, layers and pages

## All shapes

1. Choose **All shapes** in the library pane.
2. Type in **Search shapes**. Search works in English and Arabic.
3. Click a shape to add it to the active layer, or drag it to its place on the canvas. See [Draw and connect](03-draw-and-connect.md#add-a-shape).

On a touch screen, hold the shape briefly or move your finger sideways to drag it. A stroke up or down scrolls the list. Cloud icons work the same way.

The shapes are in groups, such as **General**, **Arrows**, **Basic**, **Flowchart**, **Callouts** and **UML**. They are the shapes of draw.io and open there unchanged. Type the name of a group to see its shapes.

With the keyboard, use <kbd>↑</kbd> and <kbd>↓</kbd> in the search field and press <kbd>Enter</kbd> to add the result. The six shapes you used most recently are listed first under **Recent**. When nothing matches, choose **Clear search**. To go back, press <kbd>Esc</kbd> or choose **Close library**.

## Visio stencils and templates

1. Press <kbd>Ctrl+O</kbd> and choose a Visio stencil (`.vssx` or `.vssm`). Rosoom opens **All shapes** and places the stencil at the top as a reusable group while keeping your open diagram in place.
2. Type in **Search shapes** in English or Arabic to filter masters by their localized Arabic title, universal English name, prompt or stencil name.
3. Use <kbd>↑</kbd> and <kbd>↓</kbd> in the search box and press <kbd>Enter</kbd> to insert the highlighted shape or connector master, or press <kbd>Tab</kbd> to move across the shape tiles and press <kbd>Enter</kbd> or <kbd>Space</kbd>. You can also click or drag any stencil tile onto the canvas.
4. To keep a stencil inside **My libraries**, open **My libraries**, choose **Open file** and pick the `.vssx` or `.vssm` file.
5. Opening a Visio template (`.vstx` or `.vstm`) starts an untitled diagram so <kbd>Ctrl+S</kbd> opens **Save as** and never overwrites the template.

Rosoom never runs VBA macros in `.vssm` or `.vstm` files and announces when unexecuted macros were skipped.

A stencil can have up to 4,096 masters. The library shows the first 96 of a large stencil. Search to find the others.

## Stencil packs

A stencil pack is one or more Visio stencils that stay installed, so that their shapes are there for every diagram. Press <kbd>Ctrl+K</kbd> and run **Stencil packs**.

1. Choose **Install pack**. Enter the `https://` address of a pack manifest and choose **Download**, or pick files or a folder on this computer. Several `.vssx` and `.vssm` files, or a folder of them, become one pack.
2. Type in **Search all packs** in English or Arabic. The search covers names, tags and stencils of all packs that are in use.
3. Choose a shape to place it on the page. Use the page numbers below the shapes to see more of them.
4. Use the switch of a pack to turn it off without removing it. **Remove** asks first.
5. Choose **Check update** when the publisher gives an address for updates, then **Update to** to install the new version. A failed update keeps the version that you have.

A pack manifest is a file named `pack.json` with the name, version and publisher of the pack, and the SHA-256 of each stencil. Rosoom checks each file against it before the pack is installed and each time the pack is read. A file that does not match is not used. A pack can have 64 files and 4,096 shapes.

**Macros removed** shows that a stencil has macros. They are never run, and they are not copied to a diagram or an export.

## Change shape

Select one or more shapes and press <kbd>Shift+F7</kbd> or choose **Change shape** from the command palette. Search in English or Arabic, for example **Diamond** or **معين**. Use <kbd>↑</kbd> and <kbd>↓</kbd> to browse results or <kbd>Tab</kbd> to focus a tile. Press <kbd>Enter</kbd> to apply or <kbd>Esc</kbd> to cancel.

The shapes keep their size, position, text, colours, links and data. Connectors stay attached and follow the new outline. Locked objects, groups, tables and connectors are skipped. Press <kbd>Ctrl+Z</kbd> once to undo the entire change.

## Draw a server rack

1. In **All shapes**, search for **Rack**. Choose **Rack 8U (123)** for numbers on the left or **Rack 8U (١٢٣)** for Arabic digits on the right. Unit 1 is at the bottom.
2. Search for **Network switch**, **Router**, **Firewall** or **Server**. Drag a device over the rack on the same layer. Its center picks the nearest free unit. Each device fills one unit.
3. With the keyboard, use the search arrows and press <kbd>Enter</kbd> to insert a device. Move it into the rack with the arrow keys. Inside the rack, Up and Down move by one unit. Left or Right takes it out. A screen reader announces the device and unit.
4. Move the rack to move its devices together. If all eight units are occupied, take one device out before adding another.

Search for **Wireless**, **Phone**, **Printer** or **Cloud** to finish the network diagram. The new network and rack drawings are original Rosoom artwork under MPL 2.0. They travel with the draw.io file. Downloadable sets such as Cisco have separate terms shown with each set.

## Sketch a screen

In **All shapes**, search for **Mockups**. Start with a desktop window, web page or phone frame. Enlarge it and add a button, text field, dropdown field, item list, tab strip, data table or menu bar on top.

Use the arrow keys in the search field to hear each result’s name with a screen reader. Press <kbd>Enter</kbd> to insert it. Return to the drawing and press <kbd>F2</kbd> to replace its label. Each mockup has one editable label. Add separate text boxes for additional rows or tabs.

The Arabic interface mirrors new controls and keeps the text readable. Save as `.drawio` to keep the outlines and editable labels, or export SVG to share a picture.

## Describe a software system

- In **All shapes**, search for **C4**. Use the arrow keys to hear the result names and press <kbd>Enter</kbd> to add one. Start with a person and a system. Add a relation and drag its ends onto the two shapes.
- For a closer view, add a boundary first, then place containers and components inside its dashed outline. Resize the boundary to leave room for its heading.
- Select a shape or line and press <kbd>Ctrl+M</kbd> for **Edit data**. Change `title`, `description` and, where present, `technology`. For example, name a container “Orders API” and describe it as “Receives orders from the shop”. The label shows the values on separate lines. Keep the placeholders when editing the label.
- Search for **Data flow** to connect an external entity, a process and a store. Use **Threat model** to mark trust boundaries and threats. Under **Integration patterns**, follow a message through a queue, router and translator.
- Arabic templates wrap descriptions and align them to the right. Save as **.drawio** to keep the editable shapes, connectors and data.

## My libraries and scratch pad

1. Select shapes on the canvas. Choose **All shapes**, then **My libraries**, or press <kbd>Ctrl+K</kbd> and run **My libraries and scratch pad**.
2. The first library is the **Scratch pad**. Type an optional shape name and drag the selection into the pane, or choose **Drop here or add selection**. The original stays on the canvas.
3. Type a title in **Search saved shapes**. Use <kbd>↑</kbd> and <kbd>↓</kbd> to hear each result and its position. Press <kbd>Enter</kbd> to insert a copy. Use <kbd>Tab</kbd> to reach the other controls.

Enter a library name and choose **Create**. Use **Previous library** and **Next library** to switch. Enter a new name and choose **Rename**, change the order with **Move earlier** or **Move later**, or choose **Delete** and confirm. The scratch pad stays first. **Remove shape** removes only the current entry.

Rosoom keeps libraries locally. Choose **Save a copy** to share the current library as a draw.io library file. In draw.io, choose **File** then **Open Library from** and **Device**. In Rosoom, **Open file** imports a copy of an XML or mxlibrary file. Changes stay separate from the shared file.

## Make a three-step poster

- In **All shapes**, search for **Step ribbon** under **Infographics**. Add one and type the first step. Press <kbd>Ctrl+D</kbd> twice, move the copies into a row and edit their labels.
- Select one ribbon. Press <kbd>Ctrl+K</kbd> and choose **Adjust shape handles**. Drag a yellow diamond on the ribbon, or drag **Notch depth** or **Point depth** in the inspector, or use <kbd>Left</kbd> and <kbd>Right</kbd>. Press <kbd>Tab</kbd> for the next slider. Releasing the handle commits one change. Use **Undo** or **Redo** to revisit it.
- For an Arabic poster, put the first step on the right. Select the ribbons and press <kbd>Ctrl+Shift+H</kbd> to flip them horizontally. The labels stay readable.
- Try a **Feathered arrow** from **Arrows**, a **Flag** from **Infographics**, or a **T shape** from **Advanced**. Each has its own controls. **Signs** such as **Fragile** have fixed outlines. Resize them with the selection box.
- Save as **.drawio** to keep the shapes, direction and adjustments editable.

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

Select a cell to work with its column. Enter **W** for the column width or **H** for the row height in Properties. The screen reader announces the row and column, including whether the cell is merged or in a header.

- **Add column** (<kbd>Alt+1</kbd>) inserts after the current column in reading order. **Remove column** (<kbd>Alt+2</kbd>) keeps at least one column. Move the column left or right with <kbd>Alt+3</kbd> or <kbd>Alt+4</kbd>.
- **Merge with next** (<kbd>Alt+5</kbd>) joins two adjacent cells in the same row and keeps both texts together. **Split cell** (<kbd>Alt+6</kbd>) restores the width proportions and leaves the combined text in the first cell. Use Undo to recover the separate texts.
- **Header row** (<kbd>Alt+7</kbd>) toggles bold headings. Repeat **Row colour** (<kbd>Alt+8</kbd>) or **Column colour** (<kbd>Alt+9</kbd>) to cycle through blue, yellow, green and no fill.
- Split merged cells before changing columns or pasting a range. Copy a spreadsheet range, select the first destination cell and press <kbd>Ctrl+V</kbd>. Tabs separate columns and new lines start rows. The table grows as needed. In a new Arabic table, paste and <kbd>Tab</kbd> run from right to left, even after you switch the interface language.

To connect two tables from row to row, choose the **Connect** tool and drag from a row to a row of the other table. The line moves with its row. For the usual ends, such as **Exactly one** and **Zero or more**, see [Draw and connect](03-draw-and-connect.md).

With the keyboard, press <kbd>Enter</kbd> to go into a selected table and into its row. The arrow keys move between cells. The other keys are under [Keyboard shortcuts](09-keyboard-shortcuts.md#in-a-table).

## Chen diagrams

In **All shapes**, search for **Chen**. Select **Entity** for a rectangle, **Weak entity** for a double rectangle, **Attribute** for an oval or **Relationship** for a diamond. Use the arrow keys and <kbd>Enter</kbd> to place a shape. The inspector and the screen reader identify its role even before you type a name.

For example, connect **Customer** to **Places** and **Places** to **Order**. Under **Arrowheads**, choose **None** at both ends for plain Chen lines. Add **1** and **N** as connector labels near the corresponding ends. For a crow’s-foot diagram, connect the rows instead and choose **Exactly one** at Customer and **Zero or more** at Order.

In the key column, type **PK** for a primary key or **FK** for a foreign key. In an Arabic table the key is on the right. Field names such as `customer_id` keep their left-to-right spelling.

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
- You can remove the last lane too. The pool stays, and **Add lane** puts a new lane in it.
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

Use **Frames** to place a region, network, subnet, security group, cluster or namespace on the active layer. Drag icons inside. Moving the frame moves its contents, and resizing it scales them together.

Choose the star on a tile to add it to **Favourites**. Choose it again to remove it. **Recent** keeps the last 16 logos you placed, grouped by provider.

Choose **+** to copy an SVG or PNG into **My logos**. Use a distinct file name for each logo. The library holds up to 32 logos. SVGs must be self-contained and no larger than 256 KiB. PNGs must be still images up to 2 MiB and 1,048,576 pixels, with neither side longer than 2,048 pixels.

## Pictures

Choose **Insert picture** in the library pane and pick one or more files, drag them from a folder onto the canvas, or paste a copied picture. Rosoom takes PNG, JPEG, GIF, WebP, BMP and SVG.

While pictures load, press <kbd>Escape</kbd> to cancel the whole batch. After insertion, one undo removes the batch.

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
- **Bring layer forward** moves the active layer above the next one. **Send layer backward** does the reverse. The last layer in the list is on top.
- **Duplicate layer** copies shapes and connectors together. **Select all on layer** picks the editable contents. Choose another layer and press **Move selection here**.
- To keep the contents, activate the destination and choose **Merge into active layer** on the source. To discard them, activate the source and choose **Delete layer and contents**. Unlock protected items first. One layer must remain. Undo with <kbd>Ctrl</kbd>+<kbd>Z</kbd>.
- To protect one shape or connector, select it and choose **Lock**. Select it again and choose **Unlock** in the inspector.
- Toggle **Export and print** on each layer for PNG, SVG, JPEG, WebP, PDF and printing. The current page starts with visible layers included. Changing the layer list or switching pages resets the choices. Saving keeps the original visibility.
- Use <kbd>Tab</kbd> to reach the controls and <kbd>Enter</kbd> or <kbd>Space</kbd> to activate them.

## Pages

1. Choose **Pages** in the library pane. The list shows every page.
2. Click a page to open it.
3. Choose **New page** to add a page at the end, or **Delete page** to remove the open page. Rosoom does not ask first. Press <kbd>Ctrl+Z</kbd> to bring the page back.
4. Choose **Rename**, enter a nonempty name and press <kbd>Enter</kbd>. Existing links still open the same page.
5. Choose **Copy** to insert a copy immediately after the current page. Use **Move up** or **Move down** to change the saved page order. Undo each action with <kbd>Ctrl+Z</kbd> or redo it with <kbd>Ctrl+Y</kbd>.

A diagram has at least one page and at most 64.

## Run a command by name

Press <kbd>Ctrl+K</kbd>. The command field also has **Insert rounded rectangle**, **Insert cylinder**, **Insert parallelogram**, **Add page**, **Delete current page**, **Show or hide grid** and more.

## UML diagrams

Search **UML** in Shapes. Each entry has an English and Arabic name. Select a shape and press <kbd>Enter</kbd> to go into its rows. Use <kbd>Esc</kbd> to return to its parent.

- **Class** starts with a field and a method. Use <kbd>Ctrl+Enter</kbd> to add a row. Select a row and press <kbd>Up</kbd> or <kbd>Down</kbd> to move it. Choose **Sort members** in the inspector or with <kbd>Ctrl+K</kbd> to alphabetize fields and then methods. A separator in an imported list keeps the sections apart.
- **Sequence diagram** inserts a client, a service, two activation bars and a call and reply. In Arabic the client starts on the right. Move a lifeline by its head to carry its activation. **Lifeline** adds one participant with an activation.
- For a **use case**, put ovals inside a system boundary and actors outside. For an **activity**, connect actions through a choice, fork or join. For a **state machine**, connect an initial node, states and a final node.
- For **components**, use ports and provided or required interfaces. For **deployment**, use deployment nodes, artifacts and communication paths.

Select a connector, press <kbd>Ctrl+K</kbd>, type **UML** and choose a relationship. Aggregation puts a hollow diamond at the source and composition fills it. Generalization points a hollow triangle at the parent. Realization uses a dashed line. Use **Undo** or **Redo** to change the whole relationship in one step. Save as **.drawio** to keep the shapes, member rows and message ends editable.

## Draw a BPMN process

Search Shapes for **BPMN**. Add a start event, a user task, a gateway and an end event. Use **Horizontal lanes** for participants in rows or **Vertical lanes** for columns. In Arabic the first column is on the right. Start your process there and draw toward the left. Event symbols keep their orientation.

Select a BPMN shape and press <kbd>Ctrl+E</kbd>. Press <kbd>Shift+Tab</kbd> from the style field to reach **BPMN kind**. Use the arrow keys to choose a kind, then <kbd>Ctrl+Enter</kbd> to apply or <kbd>Esc</kbd> to cancel. The label and connections stay in place. For a timer, choose **Non-interrupting boundary** and place it on the activity border. For a user task, choose **Toggle parallel instances**. Reopen the list to add a compensation mark.

Select a connector and use the same list for sequence flow, message flow between participants, or an association with a data object. Save as draw.io to keep the editable settings. SVG exports the visible paths and marks.

## Enterprise, systems and value streams

In **All shapes**, search in English or Arabic for **ArchiMate**, **SysML** or **Value stream**.

- **ArchiMate** covers strategy, business, application, technology, physical, motivation and implementation elements with their standard layer fills and corner badges, plus grouping, location and AND or OR junctions.
- **SysML** includes blocks, interface and constraint blocks, requirements, packages, diagram frames, flow ports, item flows, activities and state boxes.
- **Value stream** includes manufacturing and shared processes, data boxes, supplier or customer icons, inventory triangles, supermarkets, safety stock, FIFO lanes, kanban cards and posts, push and pull arrows, Kaizen bursts, Heijunka boxes and timeline ladders.

Select an ArchiMate or SysML connector, or a flow port, and press <kbd>Ctrl+E</kbd>. Press <kbd>Shift+Tab</kbd> from the style field to choose a relationship or port direction, then press <kbd>Ctrl+Enter</kbd> to apply or <kbd>Esc</kbd> to cancel. Save as `.drawio` to keep the draw.io styles and relationship heads unchanged.

## Draw a floor plan

In **All shapes**, search for **Floor plan**.

- Add **Wall**, **Corner wall**, **U wall** or **Room** shapes. When a wall meets another at a corner or T-junction, it snaps flush and hides the seam between them.
- Move **Left door**, **Right door**, **Double door**, **Sliding door**, **Window** or **Bay window** onto a horizontal or vertical wall. The opening aligns with the wall thickness and shows the door swing arc. A screen reader announces when an opening sits on a wall.
- Furnish rooms with **Desk**, **Workstation**, **Chair**, **Office chair**, **Table**, **Conference table**, **Sofa**, **Bookcase**, **Stairs**, **Spiral stairs**, **Elevator** and **Plant**.
- Add **Dimension line** or **Bottom dimension line** with an empty label to show live physical measurements as you resize it. Set the scale, unit and digits in [Page setup and ruler](07-arrange-and-theme.md#page-setup-and-ruler). Press <kbd>F2</kbd> to type a fixed label, or clear the label to return to automatic measurement.

## Circuits, pipes and fluid power

In **All shapes**, search for **Electrical**, **Pipes and P&ID** or **Fluid power**.

- **Electrical** provides resistors, capacitors, inductors, transformers, diodes, Zener diodes, LEDs, NPN, PNP and MOSFET transistors, operational amplifiers, AC, DC and battery sources, earth and chassis grounds, switches, fuses and logic gates.
- **Pipes and P&ID** provides flanged pipes, reducers, gate, globe, ball, check and diaphragm control valves, centrifugal and gear pumps, compressors, pressure vessels, storage tanks, distillation columns, shell-and-tube heat exchangers, condensers and field, control-room and PLC instruments.
- **Fluid power** provides ISO 1219 directional valves, hydraulic check, relief and throttle valves, single-acting and double-acting cylinders, fixed and variable hydraulic pumps, pneumatic compressors, hydraulic motors, filters, reservoirs and accumulators.

Every symbol exposes fixed perimeter terminal points and starts new connectors at right angles. When a wire or pipe ends on another wire or pipe in a T-junction, or three or more branches meet at one point, Rosoom draws a filled junction dot automatically and leaves plain four-way crossings unmarked. Select a logic gate or process valve and press <kbd>Ctrl+E</kbd> to switch its variant while keeping attached lines. Save as `.drawio` to preserve ports, orthogonal routes and junction dots in draw.io.
